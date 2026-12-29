# `slango-macros` Design

| Field | Value |
| --- | --- |
| Status | Draft |
| Date | 2026-12-29 |
| Applies to | `crates/slango-macros`, `crates/slango-codegen`, and the hidden module `__private` of `crates/slango` |

## Abstract

This document specifies milestone M6: the crate `slango-macros`, the library crate `slango-codegen`, and the changes to `slango` that both need. The procedural macro `shader!` of `slango-macros` compiles a Slang file during the compilation of a Rust crate and generates typed Rust bindings to its compute kernels, and `slango-codegen` holds the generator. The document starts from the facts about compiling Slang inside a procedural macro and, on those facts, defines the generated items and the hidden module of `slango` through which they reach the runtime core. For M10, the generated code carries the loading path and the struct layouts of each backend of `slango` inside hidden helper macros of `slango`, which keep only those of the backend that the program's `slango` is built with: the precompiled SPIR-V and the std430 structs on the backend `wgpu`, and the embedded Slang source of the shader and of every module that it imports, compiled when the module loads, with packed structs on the backend `rhi`. For M18, the generated code also holds typed bindings for ray tracing pipelines, which exist on the backend `rhi` only, and a typed kernel can take an acceleration structure. For M19, a program on the backend `rhi` can link the embedded shader with modules that its user supplies and keep the typed bindings. For M21, the generated code also takes descriptor handles and the resource tables that issue them, on the backend `rhi` only. For M22, typed kernels and ray tracing pipelines record into a batch of `slango`, and typed kernels run indirectly.

## 1. Introduction

### 1.1. Problem

The runtime API of `slango` sets every parameter by name and checks it at the dispatch (Section 9 of `docs/design/slango.md`). A misspelled name, a value of the wrong type, or a buffer of the wrong element type fails only when the program runs. A user also writes by hand every Rust struct that mirrors a Slang structure in a buffer, with its padding, and nothing checks it against Slang's layout.

A check of the stride alone of a bound buffer lets a `Buffer<u32>` bind to a `StructuredBuffer<float>` and read wrong values without an error.

### 1.2. Purpose

`slango-macros` turns these run-time mistakes into compile errors. The macro reads a `.slang` file, compiles it with the Slang of the build, and generates one typed kernel for each compute entry point and one Rust struct for each Slang structure that the kernels take, with layout assertions. For a file with ray tracing entry points, it also generates the types that name them, state a ray tracing pipeline, and hold the arguments of a trace (Section 7.8). The generated code calls the same core as the runtime API (ARCH-17).

This document implements Section 8.4 and milestone M6 (Section 15.9) of `docs/design/architecture.md`. It answers Q-26 and confirms A-10 of that design, as Sections 4.1 and 3.9 record.

### 1.3. Audience

The primary readers are the coding agents that maintain `slango-macros` and `slango-codegen` and the reviewers who check their changes. A reader is expected to know Rust procedural macros and the public API and layout snapshot of `slango` (Sections 5.1, 7.1, and 9 of `docs/design/slango.md`).

### 1.4. Scope

This document covers the macro, the generator crate, the hidden module of `slango`, the element type check of `bind`, the generated code for compute kernels and for ray tracing pipelines, errors, threading, tests, continuous integration (CI), and the examples `typed-kernel` and `path-tracer`.

### 1.5. Non-Goals

These are not part of this design:

- Typed render pipelines, typed draws, and vertex layouts, which are deferred with no milestone assigned. This includes pipelines with hull, domain, and geometry stages and mesh shading pipelines (Section 15.21 of `docs/design/architecture.md`).
- Typed bindings for plain Slang functions, which `slango` calls through its runtime API only.
- Typed kernels for generic entry points, and linking a user module on the backend `wgpu` (Section 7.11).
- A description of a ray tracing pipeline in the input of the macro (Section 7.10).
- An entry point for a build script that writes the generated code into `OUT_DIR`. It needs Slang in the build script and its own tracking, so it is not free, and it is deferred with no milestone assigned.
- A mode that embeds only the Slang source of the shader and compiles it at run time, because it cannot resolve an `import` (Section 3.5). M10 embeds the source of the shader and of every module that it imports for the backend `rhi` instead, and loads the imported modules first (SLM-24).
- A program that runs without the Slang library (Section 12, SLMQ-1).
- A re-export of the macro by `slango` (Section 12, SLMQ-2).
- A cache of the generated code that lets a crate build without Slang, as `sqlx` keeps one. Documentation is built in CI instead of on docs.rs, so it does not need one (Section 13 of `docs/design/architecture.md`).

### 1.6. Defects of Third-Party Components and Trusted Input

`slango-macros` follows Hard Rule 14 of `AGENTS.md` and Section 1.6 of `docs/design/slango.md`. The `.slang` file, every file it imports, and the path in the macro call are trusted input from the crate that calls the macro. The macro does not guard against a defect of Slang, and Section 14.6 lists the properties of compiling Slang inside the compiler, which are limits and not defects.

## 2. Requirements Language

Best Current Practice (BCP) 14 defines the key words in this section.

The key words "MUST", "MUST NOT", "REQUIRED", "SHALL", "SHALL NOT", "SHOULD", "SHOULD NOT", "RECOMMENDED", "NOT RECOMMENDED", "MAY", and "OPTIONAL" in this document are to be interpreted as described in BCP 14 [RFC2119] [RFC8174] when, and only when, they appear in all capitals, as shown here.

### 2.1. Terminology

Section 2.1 of `docs/design/architecture.md` and Section 2.1 of `docs/design/slango.md` define the terms of GPU programming and of `slango` that this document uses, such as procedural macro, compute kernel, layout snapshot, structured buffer, acceleration structure, hit group, and shader table. This document adds these terms:

- encoded snapshot: The layout snapshot of a module, with the SPIR-V of each kernel, written as a private, versioned byte string that the generated code embeds.
- expansion: One run of a procedural macro, during which it returns the tokens that replace its call.
- generated item: A Rust item that the macro emits, such as `Shader`, a kernel struct, an arguments struct, or a struct for a Slang structure.
- host dependency: A dependency that Cargo builds for the machine that runs the compiler, such as a procedural macro and everything it depends on.
- interface description: The plain, public description of a compiled module that the generator reads: its kernels and their parameters with Rust-relevant types, its ray tracing entry points and the global parameters that they share, and the files that Slang read.
- invoking file: The Rust source file that contains the call of the macro.
- rpath: A list of directories, stored in a shared library on Linux and macOS, in which the dynamic loader looks for the libraries it needs.
- trybuild: A crate that compiles small Rust programs in a test and compares the compiler's messages with an expected text, used for compile-fail tests.
- uniform structure: A structure that holds a plain value or stands beside one of the same group. The group of a global structure is the global parameters, and the group of a structure that is a parameter of an entry point is the parameters of that entry point. A value inside a `ConstantBuffer` of its own does not count.

## 3. Facts the Design Relies On

This section is non-normative. It states each fact about Slang, Cargo, rustc, and the platform that a later section relies on, once, with its consequence for the design.

### 3.1. Sources and Evidence

Each fact carries one of these marks:

- (run): Observed by running code with Rust 1.99.1 and the Vulkan SDK of the recorded Slang, on x86_64 Linux unless the fact names another platform. A GPU result holds on a hardware NVIDIA GPU and on lavapipe.
- (read): Read in the named source.
- (inferred): Concluded from other facts and not verified. Section 11 lists the assumptions on which a requirement depends.

### 3.2. Mechanism

Three mechanisms can generate typed bindings: a function-like procedural macro that compiles during expansion, a library for build scripts that writes Rust into `OUT_DIR`, and a macro that only declares the interface and checks it at run time.

- The procedural macro generates a typed kernel for `examples/shaders/saxpy.slang` and a `#[repr(C)]` struct for a structured buffer of a structure, and both give the exact expected results (run). The generated code needs only `Kernel::call`, `set`, `bind`, `dispatch`, and one load path for a precompiled snapshot (run).
- The build-script library gives clearer errors without a library path, but its diagnostics carry no span (run).
- The declared macro needs no Slang at build time, but a field of the wrong type fails only at the first dispatch (run).

vulkano-shaders 0.35.0 generates `#[repr(C)]` structs with padding and load functions from reflection. inline-spirv and include-wgsl-oil are procedural macros of the same kind, and wgsl_to_wgpu and spirv-builder are build-script generators (read, the source or documentation of each crate).

### 3.3. Loading the Macro Library

The macro library links `libslang-compiler.so.0.2026.23.1` dynamically and has no rpath of its own (run). Without `$VULKAN_SDK/lib` on the library path of rustc, `cargo build`, `cargo check`, and `cargo doc` all fail with `error[E0463]: can't find crate for 'slango_macros'`, and nothing names the missing library (run). A doctest goes through rustdoc, which loads the macro the same way (inferred).

With `cargo::rustc-link-arg=-Wl,-rpath,$VULKAN_SDK/lib` printed by the build script of the macro crate, the library gets that directory as its `RUNPATH`, and all three commands pass with `LD_LIBRARY_PATH` unset (run). A link argument of `slang-compiler-sys` would not reach the macro, because `rustc-link-arg` applies only to the targets of the package that prints it (read, the Cargo reference). Cargo removes library paths outside `target/` from every process it starts (read, the Cargo reference).

rust-analyzer loads macro libraries in its own process (read), so it needs the rpath or an environment of its own (inferred).

On Windows, an rpath does not exist, and the macro library finds `slang-compiler.dll` through `PATH`, which the CI job sets (run, on the hosted Windows runner). On the hosted macOS runner, the macro library loads in a job that sets both the rpath of SLM-12 and `DYLD_LIBRARY_PATH` (run). So whether the rpath alone suffices on macOS is not established (SLMA-5).

### 3.4. Paths and Rebuilds

A path resolved from `CARGO_MANIFEST_DIR` fails under trybuild, which compiles each case in a package of its own (run). A path resolved relative to the invoking file, through `proc_macro::Span::call_site().local_file()`, works in the workspace and under trybuild (run). `local_file` is stable since Rust 1.88.0 (read, the documentation of `proc_macro`), and its result is relative to the working directory of rustc, so it must be made absolute against that directory (run).

The documentation of `local_file` says that its result should not be embedded in the output of a macro. vulkano-shaders and include-wgsl-oil embed such paths anyway (read).

An expansion that emits `const _: &[u8] = include_bytes!("<absolute path>");` for the file and for every file of `Module::dependency_file_paths` makes Cargo rebuild the crate when any of them changes. After a change of a file that the shader imports, Cargo reports the file as changed and recompiles, and the next build is fresh (run).

`proc_macro::tracked::path` does not compile on stable Rust, and its tracking issue is open (run, read). Neither mechanism notices a new file that would change how an `import` resolves (inferred).

### 3.5. Embedding and Loading

A load from an embedded, encoded snapshot takes about a millisecond, while a load that compiles embedded source takes about 150 ms (run). The program still has `libslang-compiler.so.0.2026.23.1` as a needed library in both cases, and fails to start without the library path, because `slango` depends on `slang-compiler` unconditionally (run).

An embedded source that imports another file fails with `cannot open file 'common.slang'`, because `load_module_from_source` sets no search path (run). The precompiled snapshot resolves the import at build time (run).

An `import` resolves first to a module that the session holds under the name in the `import` declaration (`slang-session.cpp:1543` of the Slang source, read). That name is not derived from a path: `import my_helpers` finds the file `my-helpers.slang` (`slang-session.cpp:1640-1650`, read), and only the module knows its name. An `import` that the session does not hold falls back to a search of the file system relative to the path of the importing module (read).

A session with no search path that holds `base_math` and `my_helpers`, loaded from source at paths that do not exist, loads and links a shader that imports `my_helpers`, while a session without the two modules fails to load it (run). `Session::loaded_modules` reports each module under its import name, such as `my_helpers` for `my-helpers.slang`, lists the shader last, and gives each module a list of files read that holds its own file and the files of what it imports (run). The embedded load of `slango` on the backend `rhi` resolves imports the same way, with the sources at paths that do not exist and after the shader directory is moved, for a diamond of imports, a chain four deep, two files of one stem in two directories, and a module whose declared name differs from its file name, on the NVIDIA adapter and on lavapipe (run). Slang rejects a recursive import before the macro orders the modules (run).

The files that Slang reports as read by a module, through `Module::dependency_file_paths`, come in this order: the module's own file, then its `#include`d files, then the files of the modules that it imports, each importer before what it imports (`slang-module.cpp:28`, `slang-translation-unit.cpp:243`, `slang-session.cpp:2054`, `slang-check-decl.cpp:17132`, and `slang-linkable.cpp:69-75`, read). A depfile of `slangc` for a shader that includes one file and imports a module that imports another lists them in that order (run). The list therefore holds files that are not modules, such as `#include`d files and the parts of a module that `__include` adds.

### 3.6. The Vendored Route

With a statically linked Slang and no SDK, the macro library and the program have no Slang library as a needed library (run). The saxpy kernels run. Without the loader of `slang-glslang-sys`, a kernel with a structure fails at load with `UnsupportedShader` and naga's `UnsupportedInstruction(Function, CopyLogical)`, because Slang skips `spirv-opt` without `slang-glslang` (run, and read, Section 3.11 of `docs/design/slang-compiler.md`).

`slang-compiler` with its feature `vendored` installs that loader on every global session, so the copy of Slang that the macro links optimizes SPIR-V when the feature reaches that copy (SLC-34 of `docs/design/slang-compiler.md`, Section 4.3). So the SPIR-V that the macro embeds depends on the Slang of the machine that expanded the macro and on the features of the macro's copy of Slang (inferred).

### 3.7. Diagnostics, Aborts, and Cross-Compilation

A Slang error, returned as `syn::Error` at the span of the string literal, appears as a compile error with the text of `slango`'s error, which holds Slang's diagnostics with their own layout (run). A missing file gives `cannot read a Slang file` with the operating system's error as the cause (run). `proc_macro::Diagnostic` is unstable, so the macro cannot point into the `.slang` file (read).

A panic in the macro becomes `error: proc macro panicked` at the call (run). An abort, as `abort_on_exception` performs, kills rustc with `SIGABRT` and no diagnostic of its own (run).

`cargo check --target x86_64-pc-windows-msvc` from Linux passes and runs the macro with the host's Slang (run). The generated SPIR-V and snapshot do not depend on the target (inferred).

### 3.8. Documentation Builds

`cargo doc` of a crate that calls the macro loads the macro library, which links Slang, so it fails with `E0463` when rustc cannot load Slang (Section 3.3).
A documentation build therefore expands the macro with Slang like any other build. docs.rs is not supported, and CI builds and hosts the documentation instead (Sections 4.5 and 13 of the architecture design), so the macro has no form for a build without Slang.

### 3.9. Generated Code

For `struct Particle { float3 position; float mass; float2 velocity; }` in a `RWStructuredBuffer`, Slang reports offsets 0, 12, and 16 and a stride of 32 (run). A generated `#[repr(C)]` struct with a private tail padding of 8 bytes, a `const fn new`, and `size_of` and `offset_of!` assertions matches it and reads back correctly (run). Private padding fields rule out a struct literal in user code (run), and so does a private field of zero size in a layout without padding (run).

A structure in a uniform buffer is flattened into one plain value for each leaf with a dotted path such as `params.scale` (read, Section 7.1 of `docs/design/slango.md`). The reflection walk of `slango` records the Slang name of each structure among the plain values with its parameter path (run). This holds for a global `uniform` structure, a structure nested in it, a structure inside a `ConstantBuffer<Params>`, and a `uniform` structure of the entry point.

Slang reports the size of a nested structure rounded up to its alignment, and the offsets of the outer structure follow that size (run). For example, `Motion { float2 velocity; float drag; }` has a size of 16 bytes, with its fields at 0 and 8 and 4 bytes of tail padding. `Body { float3 position; Motion motion; uint id; }` then has its fields at 0, 16, and 32 and a size of 48 bytes.

In the session with the SPIR-V target, the scalar layout, and row-major matrices, the same `Particle` has a stride of 24 bytes with the same offsets, and `Body` of the test shader `nested.slang` has its fields at 0, 12, and 24, with `Motion` of 12 bytes, as `slangc -force-glsl-scalar-layout` reports as well (run). By reflection, the layout of DXIL equals this scalar layout of SPIR-V for every type that was tested, including types that a generated struct does not support (run).

For twelve structures, the generated struct of each backend has the size and the field offsets that Slang reflects in the load of that backend, and its values make the round trip through a kernel on the backend `wgpu` and on the backend `rhi`, on the NVIDIA adapter and on lavapipe (run). The `gpu` tests of the generated structs on the backend `rhi` pass on WARP in CI, so the packed layout holds with DXIL for the tested structures (run, on the hosted Windows runner).

Unit tests of the tokens generated from a hand-made interface description, formatted with `prettyplease`, run natively in a library crate (run). Miri does not run them, because neither crate holds unsafe code (SLM-4, TEST-12 of the coding standard). Every insta snapshot test of the repository sits in a module that Miri skips (read).

This confirms A-10 of the architecture design: vulkano generates typed shader interfaces from reflection.

### 3.10. Costs and Dependencies

One expansion costs about as much as one runtime load, about 150 ms (run), and the second compile of SLM-26 adds about 0.2 s to each call of the macro (run). A procedural macro runs again on every compilation of the crate that calls it, so each call adds that cost to every rebuild (run).

A release build compiles `slango`, `wgpu`, `naga`, and `slang-compiler` a second time as host dependencies of the macro (run, inferred for the cause).

The crate trybuild builds the macro and its dependencies in a package of its own, so its first run in a clean target directory takes minutes (run).

`syn`, `quote`, `proc-macro2`, `prettyplease`, `trybuild`, and `target-tuple`, which trybuild brings, are `MIT OR Apache-2.0`, which the allow-list admits. Each declares a `rust-version` of 1.88 or less (run).

`syn` 2, `syn` 3, and `prettyplease` 0.2 are in the lock file already, and `deny.toml` skips the duplicate `syn` 2 (read, `Cargo.lock` and `deny.toml`). `proc-macro-error` and `proc-macro-error2` are unmaintained (read, RUSTSEC-2024-0370 and RUSTSEC-2026-0173).

### 3.11. Facts for Ray Tracing Bindings

The runs of this section used the recorded Slang on x86_64 Linux, with Vulkan on the NVIDIA adapter and on lavapipe, and CUDA with OptiX on the NVIDIA adapter, unless a fact names Direct3D 12. The DXIL of the walks was read through reflection only.

These facts concern the generated bindings, which the `gpu` tests of Section 10 check:

- A typed trace gives the same bits as the same trace through the runtime API on Vulkan, on Direct3D 12 on WARP, and on CUDA with OptiX (run). The trace runs hit groups for triangles and for boxes, an any-hit entry point, two miss entry points, and a callable entry point.
- A typed kernel with ray queries gives the expected values on Vulkan and on Direct3D 12 on WARP (run).

These facts concern the walk of the global parameters:

- A walk that treats every binding as used gave the same paths, kinds, scalars, shapes, element types, and structure names on SPIR-V with the std430 layout, SPIR-V with the scalar layout, DXIL, and PTX, for three shaders (run). They held plain values, a uniform structure, a `cbuffer`, a `float3x2`, structured buffers of plain and of structure elements, a texture, a sampler, and an acceleration structure. The same holds on these targets for a parameter block, a nested constant buffer, and a parameter of an imported module, which an `ffi` test of `slango` checks.
- Every ray tracing entry point of a module gave the same list of global parameters in that walk (run).
- Such a walk took 2 to 11 ms after the link, while a walk with metadata took 49 to 491 ms, because metadata makes Slang generate code (run, on a loaded machine).
- A shader that tests `__VULKAN__`, `__D3D12__`, or `__CUDA__` can have another interface on each device (read).

The arguments of a trace need every global parameter:

- On CUDA, where a load takes every parameter as used, a trace that left out a parameter that no entry point uses failed with "the parameter `unusedScale` of the ray tracing pipeline traced from `rayGen` is not set" (run).
- On Vulkan, a trace accepted an argument for a parameter that no entry point uses (run).

A kernel of a module with a global acceleration structure behaves in these ways (run):

| Kernel | `rhi` on Vulkan | `rhi` on CUDA with OptiX | `wgpu` |
| --- | --- | --- | --- |
| Uses the structure | Runs | `ErrorKind::Unsupported` | `ErrorKind::Unsupported` |
| Declares it and does not use it | Runs without the structure set | `ErrorKind::Unsupported` | Runs without the structure set |

The table holds for a module that loads. On CUDA, the load of a module whose kernel calls `TraceRayInline` directly fails with `ErrorKind::Compile` (Section 3.13 of `docs/design/slango.md`).

The other entry points of a module that loads run in every column where the backend offers them. A `Shader::load` that looks up every kernel would therefore fail on CUDA for the whole module, although its ray tracing pipeline works there (run).

Reflection gives no payload size that the generated code could offer. The sizes in bytes of the same structures are these (run):

| Structure | SPIR-V, session of the macro | SPIR-V, scalar layout | DXIL | PTX |
| --- | --- | --- | --- | --- |
| `{ float4; uint2 }` | 32 | 24 | 24 | 32 |
| `{ float4; half; half }` | 32 | 20 | 20 | 32 |
| `{ float3 }` | 16 | 12 | 12 | 12 |
| `BuiltInTriangleIntersectionAttributes` | 16 | 8 | 8 | 8 |
| `{ float3; uint; uint; float3; float }`, a callable payload | 48 | 36 | 36 | 36 |

Direct3D 12 counts each scalar as 4 bytes, so `{ float4; half; half }` needs 24 bytes there, more than reflection reports (read, Section 3 of `docs/design/slang-rhi.md`). No walk sees a payload type that only a `TraceRay` call names (read). A payload size of 4 bytes, too small for the payload, passed on Vulkan with no error (run).

A mistake in a pipeline shows itself at these points when a program uses the runtime API:

- A pipeline with no ray generation entry point, an empty hit group, two hit groups of one name, a hit group named like an entry point, an entry point named twice, or a size of 0 fails in `build` with `InvalidArgument` (run).
- A trace from a ray generation entry point that the pipeline does not name fails at the dispatch (read).
- Hit groups in another order than the offsets of the instances give a wrong image with no error (run).

An expansion written by hand in the form of Section 7.8 rendered the scene of the example `path-tracer` at 256 by 256 pixels with 64 samples. Its image equalled that of the runtime API exactly on the three devices, and that of a typed kernel with ray queries exactly on both Vulkan adapters (run).

A prototype of the changes to `slango` and `slango-codegen` gave these results:

- Typed traces gave equal values on Vulkan on both adapters and on CUDA with OptiX (run). Their arguments held structured buffers of a structure, a `cbuffer`, a texture, a sampler, a parameter of an imported module, and a parameter block with a nested constant buffer, and their pipelines had any-hit and callable entry points.
- The embedded load on the backend `wgpu` rejected only the kernel that uses the acceleration structure, with `ErrorKind::Unsupported`, and the other kernel of the module ran (run).
- With a global buffer of the shader record or a global push-constant buffer that no ray tracing entry point uses, the load on Vulkan made the entry point a rejected record, and `build` failed with `ErrorKind::UnsupportedParameter`. The load on CUDA accepted the same file (run).
- A buffer of a generated struct whose layout differs on CUDA failed to bind there with `ErrorKind::InvalidArgument` (run, Section 3.13 of `docs/design/slango.md`).
- Rustdoc and Clippy accepted the generated code on both backends, apart from the lints that Section 7.8 names (run).

In a build with `wgpu`, rustc reports a use of an item that only `rhi_only!` holds as `error[E0432]: unresolved import` or `error[E0599]: no method named ray_tracing_pipeline found for struct Shader in the current scope`, and neither message names the feature `rhi` (run).

## 4. Crate Structure and Dependencies

### 4.1. Decisions

The owner decided:

1. A function-like procedural macro in `slango-macros` that runs Slang during compilation, so every crate that uses it needs Slang at build time (Section 6).
2. The generated code embeds the encoded snapshot and loads it without a call into Slang, and the program still links Slang in M6 (Section 5).
3. Compute kernels only, with generated structs for Slang structures (Section 7).
4. The element type check of `bind` in `slango` (Section 5.1).
5. `slango` does not re-export the macro in M6. A user depends on `slango-macros` directly. This answers Q-26 of the architecture design together with Sections 6.1 and 10.
6. The tests of Section 10.
7. The dependencies of Section 4.2, with no new licence and no new advisory exception.
8. The known limits of Section 14.6, which are recorded and not guarded against.
9. The separate published library crate `slango-codegen` for the generator (SLM-1).
10. The element type check of `bind` is exact for a plain element and keeps the stride check for a structure (SLM-5).

For M10, the owner decided how the generated code loads on each backend of `slango`, and that a build of `slango` has exactly one backend, which decisions 2 and 5 of Section 4.6 of `docs/design/slango.md` state. SLM-24 to SLM-26 implement them.

For M18, the owner decided the scope that Section 15.21 of `docs/design/architecture.md` states: typed bindings for ray tracing pipelines, on the backend `rhi` only. The payload size, the size of the hit attributes, and the recursion stay values that the user states, by the owner's decisions 7 and 8 of Section 4.8 of `docs/design/slango.md`. SLM-27 to SLM-34 implement M18.

### 4.2. Packages and Dependencies

SLM-1. The generator MUST live in the library crate `slango-codegen`, and `slango-macros` MUST hold only the macro entry point, the parser of its input, its path resolution, its build script, and the conversion of errors to compile errors. A procedural macro crate exports nothing but macros, so only a library crate lets a program call the generator from a build script through `generate`, and lets the integration test of the crate generate from a redacted `Precompiled` through `generate_precompiled`.

The owner approved `slango-codegen` as a separate published crate, and Sections 3.1, 3.2, and 13 of `docs/design/architecture.md` list it.

`slango-codegen` has two public functions, and both return a `proc_macro2::TokenStream`:

- `generate` takes the path of a Slang file, makes a relative path absolute against the working directory with `std::path::absolute`, calls `precompile_file`, and so Slang, and generates from its result. A path that cannot be made absolute, such as the empty path, fails with kind `Io`. The generated `include_str!` then names every file by an absolute path whatever path the caller passed, without relying on Slang to return absolute paths, which the recorded Slang does but does not document.
- `generate_precompiled` takes the result of `precompile_file` and is pure. It is `#[doc(hidden)]`, and its documentation states that it is exempt from semantic versioning like the hidden type that it takes, so that a change of `slango::__private` is not a breaking change of `slango-codegen` that no tool sees. It stays `pub`, because the integration test of the crate generates from a `Precompiled` whose paths and bytes it redacts, which keeps the snapshots independent of the machine. The crate documentation does not name it, because a link to a hidden item points to no page.

Only the tests format the tokens with `prettyplease`.

`slango-codegen` depends on `slango` with its feature `wgpu` named (SLO-30 of `docs/design/slango.md`), `proc-macro2`, and `quote`. For its tests only, it depends on `syn` with the features `full`, `parsing`, and `printing`, on `prettyplease`, and on `insta`.

`slango-macros` depends on `slango-codegen`, on `quote`, which writes the module of the second form of the input (SLM-9), and on `syn` with the features `derive`, `parsing`, `printing`, and `proc-macro`. For its tests only, it depends on `slango`, with its feature `wgpu` named, and on `trybuild`. It needs no `proc-macro2` of its own.

Both crates are published, because a published crate cannot depend on an unpublished one. For the same reason, they are published after `slango`, in the order of `release_packages` (Section 9.10.2 of `docs/design/tooling.md`).

SLM-2. `slango-codegen` MUST require `slango` with an exact version, `=x.y.z`, and `slango-macros` MUST require `slango-codegen` with an exact version, because the encoded snapshot and the hidden module of `slango` have no stability across versions (SLM-6). A mismatch would fail at load or not compile.

Each requirement also carries the path, as TOOL-25 of `docs/design/tooling.md` requires. The exact requirement on `slango-codegen` is its entry in `[workspace.dependencies]`, because only `slango-macros` inherits it.

The requirement on `slango` does not come from `[workspace.dependencies]`, although that entry is exact as well (TOOL-37 of `docs/design/tooling.md`), because SLM-2 needs an exact requirement whatever the version policy of the workspace is. So `slango-codegen` declares `slango = { path = "../slango", version = "=<version>", features = ["wgpu"] }` in its own manifest, where `<version>` is the version of the workspace. A comment there gives the reason. This requirement is the exception to DEP-2 that the coding standard states.

With an exact requirement, Cargo resolves the `slango` of the user's crate to the same version, because two semver-compatible versions of a crate cannot coexist in one build graph (inferred, SLMA-3). In the workspace, `cargo tree -i slango -e normal,dev` shows one node of `slango` that serves every member (run). That covers path dependencies with one version only, so the case of a registry with several versions stays open.

SLM-3. The crates MUST use `syn` 2 and `prettyplease` 0.2, the versions already in the lock file, and MUST NOT use `proc-macro-error` or `proc-macro-error2`.

TOOL-26 of `docs/design/tooling.md` admits an exception only for a duplicate that no change to the workspace can remove. These versions add none, while `prettyplease` 0.3 would add a skip. The two crates of error reporting are unmaintained (Section 3.10).

With these versions, the two crates add no licence, no skip, and no advisory exception to `deny.toml`. A change that needs a new licence or a new advisory exception stops, and the agent asks the owner. Every other dependency of both crates is declared once in `[workspace.dependencies]` (DEP-2).

SLM-4. `slango-macros` and `slango-codegen` MUST contain no unsafe code and MUST emit no logs, because neither needs either: they call only safe `slango` code and report every failure as a compile error or an error value. This answers Q-16 of the architecture design for both crates.

SIMP-4 of the coding standard prefers functions to macros. The macro is the deliverable of M6 that Section 8.4 of the architecture design decides, and the generator behind it is plain functions and types.

### 4.3. Cargo Features

SLM-23. `slango-codegen` MUST have exactly one Cargo feature, `vendored = ["slango/vendored"]`, and `slango-macros` MUST have exactly one Cargo feature, `vendored = ["slango-codegen/vendored"]`, both off by default, and each crate MUST NOT read its feature in its own code. Every crate between a user and `slang-compiler-sys` forwards the feature (Section 19.1 of the architecture design). The crate documentation of `slango-macros` states the split of host and target features below, with the illustration of the manifest.

With Cargo resolver 3, Cargo resolves the features of a host dependency apart from those of the target. The copy of Slang that the macro links while the user's crate builds is a host dependency, and the copy that the user's program links is a target dependency, so the feature `vendored` of `slango` does not reach the macro's copy, and that of `slango-macros` does not reach the program's copy.

A program that needs no Vulkan SDK at build time therefore enables `vendored` on both `slango` and `slango-macros`. The two copies are still built from one clone and one native build, because the host and target units of a project share the shared folder of `slang-src`. Only where `slang-src` finds no tag of Cargo above `OUT_DIR` does each unit build Slang again (Section 8 of `docs/design/slang-src.md`).

This illustration shows the dependencies of such a program:

```toml
[dependencies]
slango = { version = "1.1", features = ["vendored"] }
slango-macros = { version = "1.1", features = ["vendored"] }
```

The vendored recipes check part of this. `test-vendored` runs the tests of the modules `bindings` and `structs` of `slango-macros` with only the feature `vendored` of `slango-macros` and without a Vulkan SDK (TOOL-7 of `docs/design/tooling.md`). They pass only when the feature reaches `slang-compiler` through `slango-codegen` and `slango`, and they show that the macro expands with a statically linked Slang.

Neither crate has a feature `rhi`, by design. The user enables the backend in one place, the dependency on `slango`, and the generated code follows it through the helper macros of SLM-25.

The macro's copy of `slango` only compiles the shader at build time and creates no device, so it keeps the `wgpu` that SLO-30 of `docs/design/slango.md` names, whatever backend the program's copy has. Section 4.7 of that design states why the exclusion of the two features does not reach the macro's copy.

The other option was a feature `rhi` on `slango-macros` and `slango-codegen`, which the user would enable in addition to the feature `rhi` of `slango`, because Cargo resolves the features of the macro's dependencies apart from those of the program. It was rejected for two reasons:

- A user who enables the backend on `slango` and forgets the macro would get generated code of the other backend, which fails to compile against the program's `slango`, with an error far from the cause.
- The macro would have to choose between the backends at build time from a feature of the host copy, while what matters is the backend of the target copy, which the macro cannot see.

The helper macros need no knowledge of the target copy at build time, because the generated code names them through `::slango`, which resolves in the user's crate to the program's copy (SLM-25).

The recipes do not check the separation of host and target features for a crate that depends on both crates. When `slango-macros` is the package under test, Cargo unifies the features of its dependencies with those of its development dependency `slango`, so the test binary does not keep the two copies apart. A test build of `slango-macros` with the feature `rhi` of `slango` would therefore give one copy of `slango` both features, which SLO-29 of `docs/design/slango.md` stops. The `gpu` tests of the generated code on the backend `rhi` therefore run in the examples package, which uses the macro as an ordinary dependency (Section 10).

A program outside the workspace with `slango` on the backend `rhi` and `slango-macros` with `vendored` builds without a Vulkan SDK, keeps `wgpu` on the macro's copy of `slango` with no error of SLO-29, and runs a typed kernel with an imported module on the NVIDIA adapter and on lavapipe (run). Its generated struct is 28 bytes, against 32 on the backend `wgpu`. No recipe checks this arrangement, and it is established on x86_64 Linux only. The expected failure with `vendored` on only one of `slango` and `slango-macros` is the error of `slang-compiler-sys` that `VULKAN_SDK` is not set.

`slango-codegen` always enables `wgpu` on its own `slango`. A program whose `slango` has `rhi` can therefore use `slango-codegen` only as a build dependency or through `slango-macros`. As a normal dependency, it shares the program's `slango`, which then gets both backend features and stops with the error of SLO-29.

## 5. Changes to `slango`

### 5.1. The Element Type Check

This check changes the behaviour of `slango` for every user, macro or not.

SLM-5. The layout snapshot MUST record the element type of each structured buffer in its storage buffer record. When the recorded element is a scalar or a vector, `Call::bind` and `Draw::bind` MUST report `ErrorKind::InvalidArgument` naming the parameter unless the Rust element type has the same scalar and component count. A type that implements `StructElement` MUST NOT bind to an element that is not a structure.

When the recorded element is a structure, they MUST keep the check of the stride alone, with three exceptions:

- SLM-26 also checks a type that implements `StructElement` by the path, offset, and type of each field.
- SLO-115 of `docs/design/slango.md` checks an element that holds a descriptor handle.
- Section 8.7 of that design states the check of the arguments of indirect commands.

A check of the stride alone reads wrong values without an error (Section 1.1), while a buffer of structures must stay usable without the macro.

The full element type has the four forms that Section 7.1 of `docs/design/slango.md` defines:

- A scalar or vector of `bool`, `int`, `uint`, or `float` with its component count.
- A scalar or vector of another scalar type with its Slang name.
- A structure with its Slang name, size, and fields.
- A composite, which is a matrix, an array, or another type.

A field of a structure can be a plain value, a nested structure, or another type with its Slang name, such as `half` or `Inner[2]`. The Slang name, size, and fields of a structure are for the generator, and the check does not read them. The generator also reads the recorded element type to choose the Rust type of each buffer field (Section 7.2).

The check runs at the dispatch or the draw with the other checks of SLO-14 and SLO-26 of `docs/design/slango.md`. A buffer of scalars or arrays, such as `[f32; 4]`, still binds to a structured buffer of a structure of the same stride, so a user of the runtime API alone keeps the stride check for structures. That is a known gap: such a buffer binds by its stride alone whatever the fields of the structure are (SLMQ-5). Generated bindings are exact in both cases, because the element type that the generator emits for a structure is that structure's own struct (Section 7.3).

Section 9.3 of `docs/design/slango.md` states the rules of the check, the choices of the implementation for `bool`, other scalar types, matrices, and arrays, and the behaviour change.

### 5.2. The Hidden Module

SLM-6. `slango` MUST provide the module `#[doc(hidden)] pub mod __private`, through which generated code and `slango-codegen` reach the core of the runtime API, and MUST NOT promise any stability for it. Its contents change with any version of `slango`, and SLM-2 matches the versions exactly, so no user can depend on it.

The module holds:

- `precompile_file(&Path) -> Result<Precompiled>`, which reads the file once and compiles it exactly as `Device::load_module` does on the backend `wgpu`, with the same session, search path, and reflection walk (SLO-5 and SLO-7 of `docs/design/slango.md`). A file that cannot be read as text fails with `ErrorKind::Io`, and a path that is not valid UTF-8, or a kernel that uses two parameters with one path (SLO-105 of `docs/design/slango.md`), with `ErrorKind::InvalidArgument`. It returns a `Precompiled`, which holds the interface description and the encoded snapshot. It also compiles the file a second time, in a session with the SPIR-V target, the scalar layout, and row-major matrices, and runs the same walk there without metadata, so the walk reads type layouts only, treats every binding as used, and generates no code. It adds the packed layout of each element structure to the description (SLM-26, Section 5.5). `precompile_file` exists in both builds of `slango`, and the macro calls it in its own copy, which has the feature `wgpu` (Section 4.3).
- The types of the interface description: kernels with their name, thread group size, and parameters, each parameter with its path, kind, and type, including the Slang name of a structure and the element type of a structured buffer, and the files that Slang read. `ParameterKind::Buffer` holds, beside the access and the element, `packed: Option<Structure>`, the packed layout of an element structure. `Interface::pointees` lists the elements of the buffers that the handles of all parameters lead to, each as a `Pointee` with the same `element` and `packed`. `HandleType::Buffer` holds an index into this list, in which each `Pointee` names only earlier ones. `Interface::modules` lists every module of the session, the shader included, in the order of `Session::loaded_modules`, each as a `LoadedModule` with its module name, its path, and the files that it read.
- `Embedded<'a>` and `load_embedded(&Device, &Embedded<'_>) -> Result<Module>`. `Embedded` is defined in the backend module of the build (SLO-34 of `docs/design/slango.md`), so it is `{ encoded: &'a [u8] }` in a build with `wgpu` and `{ sources: &'a [EmbeddedSource<'a>] }` in a build with `rhi`. The generated code writes `Embedded<'static>`, and the lifetime lets the tests of `slango` build one from a `Precompiled` at run time. On the backend `wgpu`, `load_embedded` decodes the encoded snapshot and loads it with no call into Slang. On the backend `rhi`, it compiles the embedded sources in a session of their own, keeps the imported modules in the `Module`, and loads the shader through the load of SLO-37 of `docs/design/slango.md`. An empty list of sources fails with `ErrorKind::InvalidArgument`.
- `EmbeddedSource<'a>`, with the module name, the path, and the text of one embedded source, and `StructField` with `StructFieldType`, the field records of SLM-26. They are plain data in the shared part of the module and exist in both builds, because a shared module holds no backend `cfg`.
- The helper macros `wgpu_only!` and `rhi_only!` of SLM-25.
- `ENCODING_VERSION`, the version of the encoding (Section 5.3).
- The trait for generated structs (Section 5.4).
- `slang_type`, which names the Slang type of a scalar or a vector, such as `float3`. `slango` uses it for the same type in its own errors, so the generator names a type exactly as the check of a bound buffer does.
- `pointee`, which returns the `Pointee` at an index of `Interface::pointees`. It panics with an internal error when the index names none, because only a wrong description holds such an index.

Behind the module, loading is split into `layout::compile` and a crate-private load from the snapshot, which Section 7.1 of `docs/design/slango.md` describes. The encoder and the decoder of the snapshot are crate-private, and only the backend `wgpu` decodes.

Generated code calls `slango` only through its public API and this module, so it compiles and dispatches through the same core as the runtime API (ARCH-17).

The interface description has these properties:

- Its types are public types of `__private` that mirror the crate-private layout types, because the layout types stay crate-private (Section 5.3). They are not `#[non_exhaustive]`, so that tests can build them with literals and match them exhaustively.
- It describes each compute entry point and each ray tracing entry point (Section 5.5) and leaves out the vertex and fragment entry points, for which the generated code offers nothing (Section 7.5).
- The parameters of a kernel follow the order of its bindings, by set and binding. The plain values of each uniform buffer stand at the place of that buffer, and the `uniform` parameters of the entry point come last. The parameters that the compiled code does not use are listed too (Section 7.1).
- A plain value inside a structure is listed under its dotted path. Each structure among the plain values is listed once more with its path and Slang name, so the generator rebuilds the nesting from the paths (Section 3.9). The element of a constant buffer or a parameter block is listed the same way when it is a named structure that holds only plain values and descriptor handles at every depth, so that the generator gives the whole buffer one field (Section 7.2).
- The files that Slang read are part of the description and not of the encoded snapshot, so the encoded bytes embed no path of the build machine.

### 5.3. The Encoding

SLM-7. The encoding MUST be private to `slango`, little-endian, and versioned by a magic header with a version number, and its decoder, which `load_embedded` calls on the backend `wgpu`, MUST reject a byte string of another version or with trailing bytes with `ErrorKind::InvalidArgument`.

An encoding that decodes wrongly would load a kernel with wrong bindings.

The layout types stay crate-private. The generated code also asserts at compile time that `slango::__private::ENCODING_VERSION` equals the version it was generated for, so a mismatch that SLM-2 does not prevent fails to compile instead of at load.

The encoding has these properties:

- The bytes start with an 8-byte magic header, followed by `ENCODING_VERSION`, which is 5, as a little-endian `u32`. Version 5 adds the handles of SLM-53, each with a tag for what the snapshot records in its place (SLO-117 of `docs/design/slango.md`): 0 for nothing, 1 for a plain value, and 2 for the reason why `slango` cannot write one. The `slango` part of M20 adds the shape and the scalar kind of a sampled texture, the storage texture, and the comparison of a sampler (SLO-94 of that design). The version changes whenever the bytes of the encoding, or the meaning of any of them, change.
- The decoder also rejects truncated or malformed bytes with `ErrorKind::InvalidArgument`. The decoder does not panic and bounds every count by the bytes left before it allocates.
- The decoder accepts at most 256 levels of nested arrays or structures, and only bindings in descriptor sets up to 255, so that a load creates a bounded number of bind group layouts.
- The encoding writes the list `pointees` of each storage buffer and each handle parameter (Section 7.1 of `docs/design/slango.md`). The decoder rejects a handle whose index names no element type in the list, and a handle in the list that names its own element type or a later one, because a snapshot could otherwise hold a type that leads to itself. It also rejects a list of more than 128 types, the limit of the walk (Section 8.9 of that design), because the code that writes the text of an error follows a chain of them by recursion, and a very long chain would overflow the stack. The encoder checks neither the indexes nor the length, because the walk gives only earlier indexes and at most 128 types.
- The encoder returns `ErrorKind::UnsupportedParameter` for a snapshot that the decoder would reject, such as one with a count above `u32::MAX` or a binding in a descriptor set above 255. So it never writes bytes that the decoder refuses.

Section 10 lists the tests of the encoding.

### 5.4. Generated Structs and the Seal

SLM-8. `slango` MUST provide in `__private` the trait `StructElement`, with the Slang name, the stride, the constant `FIELDS` of SLM-26, and the conversion to and from little-endian bytes at the reflected offsets. It MUST implement `BufferElement` and `Element` for every type that implements `StructElement`, and MUST NOT implement `Value` or `VertexElement` for one, because no call can use a structure as a single plain value or as a vertex attribute.

Generated structs need the sealed traits, and the hidden trait is the only way in that does not unseal them for users. Its supertraits are `Copy`, `Send`, `Sync`, and `'static`.

`FIELDS: &'static [StructField]` lists every field at every depth, each nested field after the field that holds it. A `StructField` holds the dotted path of the field from the struct, such as `motion.drag`, its offset from the start of the struct in bytes, and its type, a `StructFieldType`. The type is `Plain` with the Slang type of a plain value as `slang_value_type` names it, such as `float3` or `int[4]`, `Structure` with the Slang name of a nested structure, whose fields follow under its path, or `Handle` with the Slang type of a descriptor handle and its Rust type as a `HandleFieldType` (SLM-51). Nested fields are listed as well, because a nested structure can differ inside while the stride and the outer offsets are equal, which is the sounder reading of SLM-26 (Hard Rule 7 of `AGENTS.md`).

The seal stays sound. `slango` has no unsafe code (SLO-2 of `docs/design/slango.md`), so a wrong implementation of `StructElement`, written by hand against the documentation, can produce only wrong bytes or an error, never undefined behaviour. A user who implements a hidden trait is outside the API, as with any `__private` item.

These are the consequences for a program:

- A vertex buffer of a generated struct does not compile, because the struct is no `VertexElement`.
- A generated struct given to `set` does not compile, because the struct is no `Value`. A program that uses the runtime API sets a structure among the plain values field by field, as the generated dispatch does.
- The creation of a buffer rejects an element of 0 bytes at run time.

### 5.5. Ray Tracing in the Interface Description

SLM-27. `precompile_file` MUST describe the ray tracing entry points of the shader and the global parameters that they share, and MUST describe a parameter of an acceleration structure instead of refusing it, because the generator reads nothing but the interface description. The description of a module without a ray tracing entry point holds empty lists, and SLM-28 states what that of a module without a ray generation entry point holds.

These types of `__private` hold the description. They derive what the other types of the description derive and carry the same lint exceptions:

```rust
pub struct Interface {
    // ... kernels, dependencies, modules, and pointees
    pub ray_tracing: RayTracingInterface,
}

pub struct RayTracingInterface {
    pub entry_points: Vec<RayTracingEntryPoint>,
    pub parameters: Vec<Parameter>,
    pub structures: Vec<UniformStructure>,
}

pub struct RayTracingEntryPoint {
    pub name: String,
    pub stage: RayTracingStage,
}

pub enum RayTracingStage {
    RayGeneration,
    Miss,
    ClosestHit,
    AnyHit,
    Intersection,
    Callable,
}

pub enum ParameterKind {
    // ... Value, Buffer, Texture, and Sampler
    AccelerationStructure { used: bool },
    UnusedCooperativeMatrix,
}
```

- `entry_points` follows the order of the module, and the generated code keeps that order within each stage. It also lists the entry points of a module without a ray generation entry point, from which the generator emits nothing.
- `parameters` and `structures` have the meaning and the order of the fields of the same names of `KernelInterface`. One list serves the module, because every ray tracing entry point gives the same list when every binding counts as used (Section 3.11).
- `used` states, for a kernel, whether the compiled code uses the structure, from the metadata of the first compile. For the ray tracing parameters it is always `true`.
- `UnusedCooperativeMatrix` is a `ByteAddressBuffer` or `RWByteAddressBuffer` that a kernel declares and does not use. It has no `used`, because `precompile_file` refuses a kernel that uses one with `ErrorKind::Unsupported` (Section 6.9 of `docs/design/slango.md`).
- `RayTracingStage` mirrors the crate-private type of `layout.rs`, as the other types of the description do.

`precompile_file` walks the ray tracing entry points in both of its compiles with every binding taken as used, so neither walk generates code for them. The walk of the kernels keeps its metadata.

The first compile gives the std430 layout of each element structure and the second its packed layout. The description finds a parameter of the second compile by its path, and for a kernel also by the name of the kernel. It finds the structures behind the handles of the parameter by walking both layouts side by side, because such a structure has no path of its own.

For this, `layout::walk_program` takes the usage source of the ray tracing entry points apart from that of the kernels, and `RayTracingLayout` keeps the uniform structures of the walk beside its bindings. `layout::compile` takes whether to collect the records of the ray tracing entry points, whose bindings then all count as used, and `Compilation` holds the records. `packed_structures` returns one struct, `PackedStructures`, with the parameters of each kernel and those of the ray tracing entry points, each as a `PackedParameters`.

Only the paths, kinds, and types of the ray tracing parameters reach the generated code, and they were equal on every target that was compared (Section 3.11). The offsets come from the walk of the load, as for a kernel (Section 7.1).

The encoded snapshot holds no ray tracing entry point, because the backend `wgpu` offers none. It can hold a kernel with a binding of an acceleration structure, for which the encoding has a tag (Section 9.9 of `docs/design/slango.md`). The load from the snapshot on the backend `wgpu` rejects a kernel that uses the structure and loads the others, as `Device::load_module` does (Section 3.11).

SLM-28. For a module with a ray generation entry point, `precompile_file` MUST fail when the walk of any ray tracing entry point yields a rejection, whatever its cause (Section 7.8 of `docs/design/slango.md`). It returns the kind and the text of the rejection, so the user reads at build time the reason that `build` would give at run time. When the walk rejects several ray tracing entry points, the error names the first in the order of the module. For a module without a ray generation entry point, which gets no ray tracing item (SLM-30), it MUST NOT fail for such a record, because no generated item depends on it, and `parameters` and `structures` are empty.

As an exception, a generic ray tracing entry point MUST NOT make `precompile_file` fail in any module, because it gets no generated item (Section 7.11).

These are the causes of a rejection:

- A `uniform` parameter of the entry point itself.
- A global buffer of the shader record.
- A global push-constant buffer.
- A global `ByteAddressBuffer` or `RWByteAddressBuffer`, even when no entry point uses it, because every binding counts as used. A file whose kernel declares such a buffer without using it is therefore accepted only without a ray generation entry point.
- A global pointer, for the same reason.
- A global parameter of a type that `slango` does not support, even when only another stage uses it, because every binding counts as used.

The walk reads reflection alone, so `precompile_file` refuses a file with a global buffer of the shader record or a global push-constant buffer even when no ray tracing entry point uses it. The load on Vulkan makes the same entry point a rejected record, for which `build` fails with `UnsupportedParameter`, so the macro reports at build time what a program on Vulkan would meet at run time.

In a file with a kernel, a global buffer of the shader record makes the walk of the kernel fail even when the kernel does not use it. The whole load on Vulkan and on the backend `wgpu` therefore fails with `UnsupportedParameter`, and `precompile_file` refuses such a file with or without a ray generation entry point (run).

The load on CUDA accepts a file with either buffer, and a program for CUDA alone uses the runtime API for it (Section 3.11). No run covered D3D12, where the same walk decides.

## 6. The Macro

### 6.1. Invocation and Paths

SLM-9. `slango-macros` MUST provide one function-like procedural macro, `shader!`, which takes the path of a `.slang` file as a string literal, alone or after a module declaration, and MUST report any other input as a compile error, because an input that the macro ignored would look as if it had an effect. These are the two forms:

```rust
shader!("blur.slang");

shader!(
    /// The bindings of the blur.
    pub mod blur = "blur.slang"
);
```

With the path alone, the generated items appear where the macro is called, so a user calls it inside a module of its own, once per module. The second form writes that module itself, with the outer attributes and the visibility of the declaration. The attributes, such as a doc comment, a `#[cfg]`, or an `#[expect]` of a lint, apply to the whole module.

Every generated item is `pub` in both forms, so the visibility of the module alone decides who reaches the items. Two calls in one module would define `Shader` twice, and the second form keeps a user from that mistake.

The parser accepts no suffix on the literal and nothing after it, not even a semicolon or a comma. Each message about the input says what the parser expected at the token that broke the form.

SLM-10. The macro MUST resolve a relative path against the directory of the invoking file, as `include_str!` does, through `Span::local_file`, made absolute against the working directory of rustc. When `local_file` returns nothing, the macro MUST report a compile error and MUST NOT fall back to `CARGO_MANIFEST_DIR`, because a silent fallback resolves the same literal to another file (Section 3.4).

### 6.2. Rebuild Tracking

SLM-11. The expansion MUST contain `const _: &str = include_str!("<absolute path>");` for the file and for every file that Slang read, outside the helper macros of SLM-25, so that Cargo rebuilds the crate when any of them changes, on either backend (Section 3.4).

`include_str!` tracks a file the way `include_bytes!` does. The embedded sources of SLM-24 include the files of the modules again with `include_str!`, inside the helper macro of the backend `rhi`. A file that is not valid UTF-8 fails to compile at the inclusion, which matches the load of `slango`, which reads every file as text (Section 7.1 of `docs/design/slango.md`). A `const _` that nothing uses puts nothing into the program.

The generated code therefore contains absolute paths of the build machine. When `proc_macro::tracked::path` is stable, a change replaces the trick with it. A new file that changes how an `import` resolves does not trigger a rebuild (Section 14.6).

### 6.3. The Build Script

SLM-12. The build script of `slango-macros` MUST print `cargo::rustc-link-arg=-Wl,-rpath,<VULKAN_SDK>/lib` when `VULKAN_SDK` is set and not empty and the macro is built for Linux or macOS, and `cargo::rerun-if-env-changed` for `VULKAN_SDK`, and nothing else. Without the rpath, every build of a crate that uses the macro fails with a misleading `E0463` unless the user puts the library on the path of rustc (Section 3.3).

The build script reads one variable and prints Cargo instructions. It writes no file, reaches no network, and installs nothing, so it meets Hard Rule 7 of `AGENTS.md` and SYS-5 of the coding standard. The rpath is the build machine's own directory, stored in the macro library, which only the compiler on that machine loads.

On the vendored route of the macro's copy of Slang (Section 4.3), `VULKAN_SDK` is unset or irrelevant and the macro library needs no Slang library (Section 3.6). On Windows the build script prints no link argument, and the macro library finds `slang-compiler.dll` through `PATH` (Section 3.3). Reading the directory from the `links` metadata of `slang-compiler-sys` would need a direct dependency on it and a change to its build script, so this design keeps the simpler variable.

The build script includes `instructions.rs`, which holds the logic as a plain function behind a trait for the environment, so its tests run against a fake environment (SYS-8 of the coding standard).

When the script would print the rpath, a `VULKAN_SDK` that is not valid UTF-8 stops the build of `slango-macros`. So does one that contains a comma, which the linker would read as the end of the `-Wl` argument. The message says to install the SDK in another directory.

### 6.4. Documentation Builds

The macro has no stub and no `cfg` for a documentation build, which expands the macro with Slang like any other build (Section 3.8). The generated items therefore appear in the documentation of the user's crate, and the user's crate may name them anywhere.

### 6.5. Diagnostics

SLM-14. The macro MUST report every failure as a compile error, with the text of the error and each of its causes, and MUST NOT panic for a failure it can report. A mistake in the input of the macro MUST have the span of the token that is wrong, and every other failure the span of the string literal, because the literal names the file that failed.

A panic shows as `proc macro panicked` without the structure of the error (Section 3.7).

## 7. Generated Code

### 7.1. The Shader and Its Kernels

SLM-15. The macro MUST generate a kernel struct for each compute entry point and a struct `Shader` with these members:

- `Shader::load(&slango::Device) -> slango::Result<Shader>`, which loads the embedded module with `load_embedded` and the `Embedded` constant of the build's backend (SLM-24).
- A method for each kernel, which returns the kernel struct in a `Result` (SLM-29).
- `Shader::module`, which returns the `slango::Module`.

`Shader` holds only the module, in a private field. The documentation of `Shader` lists every method that returns a kernel (Section 7.8).

SLM-16. Each kernel struct MUST have the constant `THREAD_GROUP_SIZE: [u32; 3]`, a method `dispatch(&self, args: &XxxArgs<'_>, elements: [u32; 3]) -> slango::Result<()>`, a method `dispatch_groups` with the same arguments and workgroup counts, and `kernel`, which returns the `slango::Kernel`. `dispatch` and `dispatch_groups` MUST create the call with `Kernel::call`, set every argument with the public setter and its literal path, and dispatch, so every runtime check of `slango` still runs (ARCH-17).

SLM-24. The generated code MUST define `EMBEDDED`, a private associated constant of `Shader` of the type `slango::__private::Embedded`, twice, once inside each helper macro of SLM-25, and `Shader::load` MUST pass it to `slango::__private::load_embedded`. The constant of the backend `wgpu` MUST hold the encoded snapshot. The constant of the backend `rhi` MUST hold, as the embedded sources, the shader and every module that it imports, each with its module name, its absolute path, and its text through `include_str!`, with every module after each module that it imports and the shader last. On the backend `rhi`, `load_embedded` MUST create one session for the load as SLO-37 of `docs/design/slango.md` states, load each imported module from its source under its module name in the given order, and then load the shader as `Device::load_module_from_source` does.

This implements the owner's decisions 2 and 6 of Section 4.6 of `docs/design/slango.md`. A shader program of the backend `rhi` needs a program of a session that reproduces the device session (SLO-37 of that design), so it cannot use the SPIR-V of the macro's session, and it needs the source. The source of the shader alone cannot resolve an `import` (Section 3.5), so the backend loads the imported modules first, under the names that their `import` declarations use, so that each `import` finds its module in the session, which Section 3.5 confirms.

`precompile_file` records every module of its session, the shader included, from `Session::loaded_modules`, with the name, the file path, and the files read of each module. The list of files that Slang read for the shader cannot serve, because it also holds files that are not modules and holds no module names (Section 3.5). `slango-codegen` orders them in the function `in_import_order`, which calls no Slang and reads the file system only to make paths canonical, so that a unit test without Slang tests the order. A module comes after every other module whose file appears in its own list of files read (`Module::dependency_file_paths`), so the shader comes last. The order therefore rests on no order of a list of Slang. A cycle and a description without a module fail with `ErrorKind::Compile` (SLM-20). Slang rejects a recursive import first, so no real input reaches the branch of a cycle (Section 3.5).

The macro still compiles the shader at build time with the session of the backend `wgpu` (Section 5.2). That compile checks the shader, gives the interface description from which the generator emits the typed bindings, and gives the encoded snapshot. On the backend `rhi`, the load walks the shader again in the session of the load, and the generated dispatch sets every argument by its path through the runtime API (SLM-16), so the offsets that the backend `rhi` uses come from that walk and not from the build.

The expansion already holds the absolute paths of the build machine (SLM-11). On the backend `rhi` they also reach the program, as the paths of the modules in the diagnostics of Slang, which the design accepts because the paths name the files that the diagnostics concern.

An embedded module loads wherever the program runs, also after the shader directory is moved, because the session holds it by its module name (Section 3.5).

A file that the shader or an imported module includes with `#include` or `__include` is not a module, so the embedded sources do not hold it. When the program runs, Slang would look for the file at its path on the build machine and read whatever is there. The generated code therefore MUST hold one `compile_error!` inside `rhi_only!` for each included file, so that such a shader fails when the program compiles with the feature `rhi` and still works with the feature `wgpu`, whose snapshot needs no source. This is the message:

```text
the Slang file `<module path>` includes the file `<file>` with `#include` or `__include`, but the bindings embed only modules when slango has the feature `rhi`, so make the included file a module and `import` it
```

The function `included_files` finds these files. It goes through the modules in the order of `in_import_order` and returns each file that a module read and that is the file of no module, once, with the first module that lists it. Both functions compare files by their canonical paths, so an `import` through `..` or a symbolic link is no include. A path that cannot be made canonical is compared as it is.

A file that a shader both includes and imports is the file of a module, so the check does not report it (Section 14.6). A custom file system could serve included files from embedded text, but slang-rhi takes no file system and `slang-compiler` defers its own (Section 15.22 of the architecture design).

SLM-25. `slango` MUST provide in `__private` two macros, `wgpu_only!` and `rhi_only!`, each defined with `macro_rules!` under the `cfg` of its backend feature to expand to its input, and under the opposite `cfg` to expand to nothing. The generated code MUST put every item that only one backend needs inside the macro of that backend, and name the macros by their full paths through `::slango::__private`.

A `macro_rules!` macro is expanded in the crate that calls it, but its definition is fixed when the crate that defines it compiles. The generated code expands in the user's crate, where `::slango` names the program's own copy of `slango`, which is a target dependency with the program's backend feature (Section 4.3). So `wgpu_only!` keeps its items exactly when the program's `slango` has the backend `wgpu`, and the macro, which runs with its own copy of `slango` on the host, needs to know nothing of the program's backend. The generated code then carries only the loading path and the struct layouts of the program's backend after expansion, as decision 5 of Section 4.6 of `docs/design/slango.md` requires.

The macros are `#[doc(hidden)]` and exported from the root of `slango` with `#[macro_export]` as `macro_rules!` requires, each defined twice under opposite backend `cfg`s and taking `$($item:item)*`, and `__private` re-exports them. SIMP-5 of the coding standard states the rule for this pattern, as Hard Rule 13 of `AGENTS.md` requires.

In a build with `rhi`, only the backend `wgpu` decodes the encoding, so the crate root of `slango` carries an `expect(dead_code)` on the module `encoding` for that build outside tests, the narrowest scope that may hold a backend `cfg` by SIMP-2.

These items of the generated code sit inside a helper macro:

| Item | `wgpu_only!` | `rhi_only!` |
| --- | --- | --- |
| The associated constant `EMBEDDED` of `Shader` | The encoded snapshot | The embedded sources |
| The `compile_error!` for each included file (SLM-24) | Absent | Present |
| The `compile_error!` for each kernel left out, and for the ray tracing items when they are left out (Section 7.5) | Absent | Present |
| The element form of each generated struct (Section 7.3) | The std430 layout of the macro's session | The packed layout of SLM-26 |
| The `const` block of layout assertions of each element struct | The std430 offsets and size | The packed offsets and size |
| The assertion of `ENCODING_VERSION` | Present | Absent, because the backend `rhi` reads no encoded snapshot |
| The kernel struct, the arguments struct, and the method of a kernel that uses an acceleration structure (SLM-29) | Absent | Present |
| The ray tracing items (Section 7.8) | Absent | Present |
| `Shader::link_modules` and `Shader::from_module` (SLM-40) | Absent | Present, except one whose name the method of a kernel has |
| The indirect methods of every kernel struct (SLM-55) | Absent | Present |

Everything else, which is `Shader`, the kernel structs, the arguments structs, and the remaining methods of the kernels without an acceleration structure, the uniform form of each struct, and the tracking of SLM-11, sits outside both macros, because it is the same on both backends.

SLM-26. For each element structure, the macro MUST emit the element form of Section 7.3 twice, with the std430 layout of the macro's session inside `wgpu_only!` and with the packed layout that `precompile_file` reads from the session with the scalar layout inside `rhi_only!`. Both forms MUST have the same name, the same public fields, and the same `new`. At a dispatch or a draw, the check of the element of SLM-5 MUST compare, for a buffer of a type that implements `StructElement`, the stride and the path, the offset, and the type of each field of `FIELDS` with the structure that the snapshot of the device's load records, and MUST fail with `ErrorKind::InvalidArgument` that names the struct and the first field that differs.

The generator requires the packed structure to have the same name and field names as the std430 one, and each field the same Rust type and size, and reports a missing or different packed layout as `Unsupported`. The check compares the Slang type of a plain field, so a `float3` field does not bind to an `int3` field of the same offset. It compares the fields of a nested structure and not its name, as it compares a scalar or a vector by its type and not by a name. The check runs after the check of the stride and the element type, on both backends, and its messages follow the text `the parameter `<path>` of <kernel or pipeline> ` with one of these:

```text
has elements that are not a structure, and the bound buffer has elements of the Rust struct `<R>`
has elements of the structure `<S>` with the field `<f>` at byte <n>, and the bound buffer has elements of the Rust struct `<R>` with that field at byte <m>
has elements of the structure `<S>` with the field `<f>` of the Slang type `<t>`, and the bound buffer has elements of the Rust struct `<R>` with that field of the Slang type `<u>`
has elements of the structure `<S>` with the field `<f>` at byte <n>, and the bound buffer has elements of the Rust struct `<R>` without that field there
has elements of the structure `<S>`, and the bound buffer has elements of the Rust struct `<R>` with the field `<f>` at byte <n>, which the structure lacks
```

A field of a nested structure is named "the structure `<name>`" in place of "the Slang type `<t>`".

A build has one backend, so a generated struct has one layout in the program, that of its backend. Its bytes are what the shader reads, except for a structure that has another layout on a CUDA device, whose buffer the check refuses there (Section 14.6).

The packed layout comes from the scalar layout of SPIR-V, which the macro can compile on any machine, while the layout of DXIL would need `dxcompiler` at build time. The two agree for every structure that was measured (Section 3.11 of `docs/design/slango.md`) and for every type tested by reflection, and the generated structs of the tests run on WARP (Section 3.9). That they agree for every structure that a generated struct may hold is SLMA-7. On both backends, the offsets and the stride that the program uses come from the reflection of its own load, and the full check of SLM-26 makes a mismatch, such as one that SLMA-7 would miss on D3D12, fail at the call instead of corrupting the elements.

The second compile of `precompile_file` reads only type layouts, so it generates no code and needs no `dxcompiler`. It costs one more compile of the module in each expansion of the macro, about 0.2 s (Section 3.10). It does not define the preprocessor macros that a device defines for its graphics API, such as `__VULKAN__` or `__D3D12__`. Where the structures or the kernels of a file depend on them, the generated bindings can differ from what the load reflects, and the load or the check of this requirement fails with an error of `slango` instead of running with a wrong layout (Section 14.6).

The arguments struct `XxxArgs<'a>` has one public field for every parameter of the kernel, including a parameter that the compiled code does not use, so the generated API does not change when an optimization drops a parameter. The exceptions are an acceleration structure or a byte-address buffer that the kernel declares and does not use (SLM-29), and a descriptor handle in the case of SLM-50. The struct has the lifetime only when it holds a reference.

### 7.2. Parameters

SLM-17. The generator MUST map each parameter to a field as this table shows, and MUST report every other parameter as a compile error (Section 7.5):

| Slang parameter | Field type | Set with |
| --- | --- | --- |
| `bool`, `int`, `uint`, or `float` | `bool`, `i32`, `u32`, or `f32` | `set` |
| A vector of `N` of these | `[T; N]` | `set` |
| A matrix of `R` rows and `C` columns | `[[T; C]; R]` | `set` |
| An array of any of these | `[U; N]`, nested from the outermost length | `set` |
| A structure | The generated struct (Section 7.3) | `set` of each leaf by its dotted path |
| A structured buffer of an element with a built-in `Element` | `&'a slango::Buffer<T>` | `bind` |
| A structured buffer of a structure | `&'a slango::Buffer<S>`, with `S` the generated struct | `bind` |
| A texture, read-only or read-write, of every shape that SLO-94 of `docs/design/slango.md` lists (SLM-45) | `&'a slango::Texture` | `texture` |
| A sampler, `SamplerState` or `SamplerComparisonState` | `&'a slango::Sampler` | `sampler` |
| A `RaytracingAccelerationStructure` that the kernel uses, or that a module with ray tracing items declares (SLM-29, SLM-33) | `&'a slango::Tlas` | `tlas` |

The table also holds for the global parameters of the ray tracing entry points (SLM-33), whose setters are those of `slango::Trace`. Section 7.13 adds the rows for descriptor handles.

SLM-45. The generator MUST map every texture parameter to the one field type `&'a slango::Texture`, and the documentation of the field MUST state the Slang type of the parameter and whether the kernel only reads it or also writes it. The type does not tell the shapes apart, so the documentation is what tells a program which texture to create, and `slango` checks the texture at the dispatch (SLO-95 of `docs/design/slango.md`). The documentation of a sampler field MUST state whether the sampler needs a comparison.

With one type for all textures, a program can pass the handle that `Texture::level` returns to any field. The interface description therefore holds the shape, the scalar kind, and the access of each texture. It does not hold the format of a `[format(...)]` attribute, because the snapshot of `slango` does not hold it (SLO-94 of that design). Neither the generated type nor its documentation therefore names the format. A kernel with a read-write texture gets its bindings in every build, and on the backend `wgpu` its method returns `ErrorKind::Unsupported` (SLO-98 of that design).

A constant buffer or a parameter block has one of two forms:

- When its element is a named structure that holds plain values only at every depth, the whole buffer is one field of the generated struct, such as `block: Settings`. A program can then build the value once and pass it to several kernels. Section 7.13 states when a structure that also holds descriptor handles is one field.
- Otherwise, each member becomes a field of its own under its path, such as `block_scale` for `block.scale`. This holds for a `cbuffer`, whose element has no name, and for an element that holds a resource at any depth, which no plain struct can carry. A nested structure of plain values in such an element keeps a field of its own struct, such as `lookup_range` for `lookup.range`. The generator refuses a buffer of this form inside a uniform structure (Section 7.5).

The dispatch sets each plain value by its path in both forms (Section 7.1 of `docs/design/slango.md`). The documentation of each buffer field says whether the kernel reads it or reads and writes it.

### 7.3. Structures

SLM-18. For a Slang structure that is the element of a structured buffer, the generator MUST emit a `#[repr(C)]` struct with a public field at each reflected offset and private padding fields for every gap and the tail. It MUST also emit a `const fn new` that takes every public field, an assertion of its size and of every field's offset, and an implementation of `StructElement`.

The assertions use `size_of` and `offset_of!` in a `const` block. A layout that Rust and Slang see differently then fails to compile instead of reading wrong values.

A field is `f32`, `i32`, `u32`, a vector of these, an array of these whose size is its length times the element size, or another generated struct. For a structure that appears only as a uniform value, the generator emits a struct with public fields, `new`, and no padding or assertions, because `slango` writes each leaf at its reflected offset (SLO-13 of `docs/design/slango.md`).

Every generated struct derives `Clone`, `Copy`, `Debug`, and `PartialEq`, and also `Eq` and `Hash` when neither it nor a structure in it has an `f32`. It implements `Default` with every value zero. The implementation is written out and calls `new`, because the standard library has no `Default` for an array of more than 32 elements.

A structure is emitted once, under its Slang name in upper camel case (Section 7.4), however many parameters use it. The constant `StructElement::SLANG_NAME` keeps the Slang name.

The element form is built as follows:

- The struct is `#[repr(C)]`, with its public fields in the order of their offsets. A private array of `u8` fills each gap and the tail, named `_padding0`, `_padding1`, and so on in the order of the offsets.
- `new` is a `const fn` marked `#[must_use]`. It takes the public fields in their order and sets every byte of padding to zero.
- A `const` block asserts that `size_of` equals the stride that Slang gives the structure and that `offset_of!` of each field equals its reflected offset. Each assertion has a message that names the struct, and the field for an offset.
- The implementation of `StructElement` gives the Slang name and the stride. `write_bytes` appends each scalar as little-endian bytes in the order of the offsets, and zero for each padding. `read_bytes` returns `None` for bytes of another length, and otherwise reads each scalar at its offset with checked slicing, so it cannot panic.
- A nested structure of an element is an element struct of its own, emitted before the struct that holds it. The outer struct holds it as a field at its reflected offset, and writes and reads it through its own implementation of `StructElement`.
- The element form, with its assertions and its implementation of `StructElement`, is emitted once for each backend, with its own padding, offsets, stride, and `FIELDS` of that backend's layout, inside the helper macro of that backend (SLM-26). The documentation of the packed form names the packed layout that Slang gives the structure in a structured buffer for `slango` with the feature `rhi`.
- A layout without padding gets one private field of zero size, `_padding0: [u8; 0]`, so that a struct expression compiles in neither form and a value is created with `new` on both backends. The documentation of the struct and of `new` says which of the two cases holds.

The uniform form is a plain struct with public fields, `new`, and the same derives, and with no `#[repr(C)]`, padding, or assertions. Its fields are the leaves and the nested structures whose path is the path of the structure followed by one name, in the order of their first leaf among the parameters. A leaf may be any plain value of SLM-17, such as a `bool`, a matrix, or an array.

The documentation of the uniform form tells a user to create a value with `new` or `Default`. A struct expression stops compiling once the shader also declares a structured buffer of the structure, because the struct then takes the element form with its private field, while `new` and `Default` exist in both forms.

The arguments struct has one field for each outermost uniform structure, at the place of its first leaf, and the dispatch sets every leaf by its dotted path, such as `params.light.colour`. Section 7.2 states which constant buffers count as such a structure. A uniform structure with no leaves still gets its field, after the other parameters.

A structure that is both an element and a uniform value is emitted once in the element form, which serves both, whichever use comes first. Every use of one structure name by the generated items must give the same field names and Rust types, and two uses as an element must also give the same layout. Otherwise the generator reports a name conflict (Section 7.4).

A generated item needs the structures of the parameters for which it has a field, including those that only a descriptor handle names. Every other structure that a kernel or the ray tracing items declare as a plain value, as the element of a structured buffer, or as a field of such an element also gets a struct. This includes the structures of a kernel or of ray tracing items that Section 7.5 leaves out, and those of a parameter for which the item has no field.

Release `1.0.0` generated these structs, so a program can name them. An unused structure must not make a shader fail, so a structure that no generated item needs gets no struct, and causes no error, in these cases:

- It holds a descriptor handle, or the shader reaches it only through one.
- Section 7.5 does not support it, for example because of the type of a field or a resource inside it.
- It or one of its fields has a name conflict, such as two fields with one Rust name (Section 7.4).
- It holds a structure to which one of these cases applies.

A buffer inside such a structure that holds more than plain values and descriptor handles is none of these cases. The struct only has no field for it.

The generated items and the structures that they need take their names first. Of two other structures with different Slang names and one Rust name, the first that can have a struct gets it. Of two different structures with one Slang name, only one that a generated item needs gets a struct.

The generator leaves a kernel or the ray tracing items out only when the first error that it finds there has the kind `Unsupported`. A name conflict that it finds there before the unsupported parameter therefore still fails the shader.

A structure that the generated items need only as a plain value gets the element form when any kernel or the ray tracing items, left out or not, declare it as an element or as a field of one. If the generator cannot emit that form, the structure keeps the uniform form without an error.

A generated `new` with more than seven arguments carries `#[expect(clippy::too_many_arguments, reason = "...")]`, whose reason says that `new` takes one argument for each field of the Slang structure. Without it, Clippy's default limit of seven arguments fires in the crate that calls the macro.

The cost is that a crate that raises `too-many-arguments-threshold` in its Clippy configuration sees `unfulfilled_lint_expectations` from Clippy for a generated `new` whose argument count is above seven and within that threshold. `#[allow]` is ruled out by Hard Rule 6 of `AGENTS.md`. Section 4.4 of the coding standard lists this exception.

### 7.4. Names

SLM-19. The generator MUST derive each Rust name from its Slang name by fixed rules and MUST report a compile error that names both Slang names when two generated items or fields get the same Rust name. Section 7.3 has the exception for a structure that no generated item needs.

A silent rename would make the generated API depend on the order of declarations.

The rules are these:

- A Slang name is split into words, and every conversion joins the same words. A word ends at `_` and `.`, before an uppercase letter that follows a lowercase letter or a digit, and before the last capital of a run of capitals that a lowercase letter follows.
- Snake case writes the words in lowercase with `_` between them and keeps a leading and a trailing `_`. Upper camel case writes each word with one capital and drops every `_`, apart from a leading one before a digit, without which the name would be no identifier.
- A field name of an arguments struct is the path in snake case. The Rust name of a field of a generated struct is the Slang field name in snake case, not its path.
- A kernel struct name is the entry point name in upper camel case, and its arguments struct adds `Args`. The method of `Shader` that returns the kernel has the entry point name in snake case.
- A struct name is the Slang name of the structure in upper camel case.
- A variant of a stage enumeration has the name that a kernel struct of the entry point would have (SLM-31).
- A strict or reserved keyword of edition 2024 becomes a raw identifier, in a struct and in the dotted access of the dispatch, such as `args.filter.r#type`.
- The generated code names every item of `core` and `slango` by its full path, such as `::core::result::Result::Ok`, so an item of the user's module cannot shadow it.

This table shows the conversions:

| Slang name | Snake case | Upper camel case |
| --- | --- | --- |
| `CSMain` | `cs_main` | `CsMain` |
| `MY_KERNEL` | `my_kernel` | `MyKernel` |
| `HTTPServer` | `http_server` | `HttpServer` |
| `gHDRScale` | `g_hdr_scale` | `GHdrScale` |
| `Texture2D` | `texture2_d` | `Texture2D` |
| `_Tail` | `_tail` | `Tail` |
| `two__parts` | `two_parts` | `TwoParts` |
| `_3DGrid` | `_3_d_grid` | `_3DGrid` |

These names follow C-CASE and API-3 of the coding standard, so a generated item reads like any other Rust item.

These are compile errors of the kind `NameConflict`, apart from the exception of Section 7.3:

- A name that is not a Rust identifier: `self`, `Self`, `super`, `crate`, `_`, an empty name, a name that starts with a digit, a structure name such as `Pair<float>`, and a name with a character that is not ASCII, which is rejected and never mapped.
- A name that every module takes: the type `Shader` and the methods `load` and `module` of `Shader`. The names of the two link methods are not taken (SLM-40).
- A name that is reserved in every module for a later version: the types `RenderPipelineOptions` and `ShaderRenderPipeline`, and the methods `device`, `new`, and `render_pipeline` of `Shader`. Without the reservation, a version that adds the item would break each shader that uses its name.
- A name of a ray tracing item in a module with a ray generation entry point: the types of Section 7.8 and the method `ray_tracing_pipeline` of `Shader`. These names are taken whichever stages the module has, so a kernel `miss` is a conflict there even without a miss entry point. The name `ray_tracing_pipeline_with` is no conflict (SLM-60).
- Two entry points of one ray tracing stage with one variant name, such as `missBlack` and `miss_black`.
- Two items with one Rust name. The name of each arguments struct takes part in the search, so a kernel `scale` beside a kernel `scaleArgs` is a conflict.
- A struct name that equals another type name in the same scope as `Shader`, the kernel structs, and the arguments structs, such as a structure `Step` beside a kernel `step`, and two structures whose names give one Rust name, such as `Light` and `light`.
- A Slang field named like a padding field, such as `_padding0`, because the padding fields take their names after the public fields.
- Two different structures with one Slang name, such as `Item` in two namespaces.

The message names the two items in the order in which they take the name: `Shader` and its reserved names, the ray tracing items, the kernels, and then the structures. A kernel takes its two type names before the name of its method.

### 7.5. Unsupported Input

The generator reports each of these as an error of the kind `Unsupported` (SLM-20), which the macro reports as a compile error, apart from the exception of Section 7.3 and the exception for the backend `rhi` below:

- A structured buffer whose element is not `i32`, `u32`, `f32`, or an array of four of them, which are the scalar and array types of `Element`. Examples are a vector of 2 or 3 components such as `float3`, `bool`, another plain type such as `half` or `vector<double,2>`, and a matrix, an array, or another composite type.
- A parameter that `precompile_file` of `slango` rejects with `UnsupportedParameter`, such as a 64-bit or 16-bit scalar value. The error of `slango` is the source.
- A kernel that uses a byte-address buffer or cooperative vectors, which `precompile_file` rejects with `Unsupported`. The error of `slango` is the source.
- A field of an element structure, at any depth of nesting, of a type that Section 7.3 does not list. Examples are a `bool`, a vector or an array of `bool`, a matrix, and a field of another type, such as `half` or `double`. An array whose stride differs from the size of its element, such as `float3 a[2]`, is also unsupported.
- A structure that inherits from another, as the element of a buffer, as a uniform, or behind a handle, because the generator makes no struct for it.
- A structured buffer of a structure of 0 bytes, because `StructElement` needs a stride above zero.
- An element structure with a field that starts inside the field before it, with a size that ends before its last field, or with an offset or array size that overflows the computation of its layout. These checks do not guard against Slang. The interface description is public and can be built by hand, and the generator computes the padding from it with checked arithmetic.
- A resource, such as a texture, or a constant buffer or a parameter block that holds more than plain values and descriptor handles, at any depth inside a uniform structure. The generated struct holds plain values and descriptor handles only. The message says to declare the resource, or the whole buffer, outside the structure. An acceleration structure or a byte-address buffer that the kernel does not use is no error at any depth, because it needs no argument.
- A ray tracing entry point that SLM-28 refuses, such as one with a `uniform` parameter of its own. The error of `slango` is the source.
- The path of a file that Slang read that is not valid UTF-8, which the tracking of SLM-11 cannot write.

A structure that is not a uniform structure gets no generated struct, so its members, resources included, become fields of the arguments struct under their paths. Section 7.2 has the rule for the element of a buffer. Inside a uniform structure, a buffer that holds only plain values and descriptor handles is a field of the generated struct.

The exception covers a refusal of the generator itself for a kernel that uses an acceleration structure or takes descriptor handles, or for the ray tracing items (Section 7.8). A kernel takes handles when its code uses the bindless heap or a structured buffer that holds handles. All these items exist on the backend `rhi` only, so a program on the backend `wgpu` does not need them.

The function `bindings` leaves out only the kernel or the ray tracing items, and the documentation of `Shader` does not name them. Section 7.3 states which of their structures get a struct. For each kernel left out, and for the ray tracing items, the generated code holds one `compile_error!` with the text of the error inside `rhi_only!`. The build with `rhi` therefore fails with that text, and the build with `wgpu` compiles.

A global parameter belongs to every kernel. When a module also has a kernel that uses no acceleration structure and takes no handles, an unsupported global parameter of that kernel is therefore an error on both backends. The refusals whose source is an error of `slango`, such as that of a `Tuple` that can hide a handle (SLO-115 of `docs/design/slango.md`), and that of a path that is not valid UTF-8, are always errors on both.

A module with render entry points compiles, and the generated code offers nothing for them. A user reaches them through `Shader::module`. A module with a generic entry point compiles too, and Section 7.11 states how a program runs it.

The message names the parameter by its path and the kernel, or `the ray tracing entry points` in place of the kernel for a parameter of Section 7.8, and gives the reason. For an unsupported field, it also names the field and the structure that holds the field, which is the nested structure for a field of one.

The functions of `emit.rs` and `emit/structs.rs` that write these messages take the owner of the parameter as an argument instead of naming a kernel in their text.

The `Display` text of the error puts `cannot generate the bindings: ` before it:

```text
the parameter `cells` of the kernel `grow` is not supported, because the field `alive` of the structure `Cell` is a `bool`, which a generated struct does not support
```

### 7.6. Usage Illustration

This illustration shows the form of the generated API for `saxpy.slang` and has not been compiled. A line marked `// ...` is elided:

```rust
mod saxpy {
    slango_macros::shader!("../shaders/saxpy.slang");
}

fn run(device: &slango::Device) -> slango::Result<Vec<f32>> {
    // ... create the buffers x, y, and result as slango::Buffer<f32>
    let shader = saxpy::Shader::load(device)?;
    let args = saxpy::SaxpyArgs { a: 2.0, count: 4, x: &x, y: &y, result: &result };
    shader.saxpy()?.dispatch(&args, [4, 1, 1])?;
    result.read()
}
```

### 7.7. Kernels Reached Through a Method

SLM-29. For every kernel that Section 7.5 does not leave out, the macro MUST generate a method of `Shader` that looks the kernel up and returns `slango::Result` of the kernel struct, because a device can reject one kernel while the rest of the module works (Section 3.11). The method has the same form for every kernel, so a new parameter in the shader never changes how a program reaches the kernel.

The load of the module creates the kernels, so the method only looks one up. A rejected kernel therefore fails in its method and not in `Shader::load`.

The cases differ in where the items sit and in the fields of the arguments struct:

| Kernel | Kernel struct, arguments struct, and method | Field for the parameter |
| --- | --- | --- |
| Has neither an acceleration structure nor a byte-address buffer | Outside both helper macros | One for each parameter |
| Uses an acceleration structure | Inside `rhi_only!` | `&'a ::slango::Tlas`, set with `tlas` |
| Declares an acceleration structure and does not use it | Outside both helper macros | None |
| Declares a byte-address buffer and does not use it | Outside both helper macros | None |

On the CUDA and CPU device types, every binding counts as used, so the method of a kernel with an unused byte-address buffer returns `ErrorKind::Unsupported` there, while `Shader::load` works (Section 6.9 of `docs/design/slango.md`). On every other device, the method returns the kernel. A kernel that uses a byte-address buffer is unsupported input (Section 7.5).

The backend `wgpu` can run a kernel that declares an acceleration structure without using it, and no kernel that uses one. A field for an unused structure would name a value that no program on `wgpu` can create, and no device needs it set: Vulkan runs the kernel without it, and CUDA rejects the kernel in both cases (Section 3.11).

The kernel struct and the arguments struct have the form of SLM-16. The method has this form for a kernel `traceQueries`, and the generator writes the text of the documentation with the name of the kernel:

```rust
impl Shader {
    /// Returns the kernel `traceQueries`.
    ///
    /// The load of the module created the kernel, so the call only looks it
    /// up and returns a handle to it, which a program can keep.
    ///
    /// # Errors
    ///
    /// Returns a [`slango::Error`] for the reasons that
    /// [`slango::Module::kernel`] gives, such as one of the kind
    /// [`Unsupported`](::slango::ErrorKind::Unsupported) when the device
    /// cannot run the kernel.
    pub fn trace_queries(&self) -> ::slango::Result<TraceQueries> {
        ::core::result::Result::Ok(TraceQueries {
            kernel: ::core::clone::Clone::clone(self.module.kernel("traceQueries")?),
        })
    }
}
```

The method sits in an `impl Shader` block of its own, because a helper macro takes whole items and cannot hold one method of a shared block (SLM-25). A program that calls the kernel often keeps the returned struct, whose creation is a lookup by name and a clone of a handle.

### 7.8. Ray Tracing Pipelines

SLM-30. For a module with at least one ray generation entry point, the macro MUST generate the ray tracing items of this section, each inside `rhi_only!` and at the top level of the generated code, beside the kernel structs, unless Section 7.5 leaves them out. For a module without a ray generation entry point it MUST generate none of them, because a pipeline needs one.

The items are these:

| Item | Content |
| --- | --- |
| `RayGeneration`, `Miss`, `ClosestHit`, `AnyHit`, `Intersection`, and `Callable` | The entry points of one stage (SLM-31) |
| `ShaderHitGroup<'a>` | The name and the entry points of a hit group (SLM-32) |
| `RayTracingPipelineOptions<'a>` | The entry points, hit groups, and limits of a pipeline (SLM-32) |
| `RayTracingArgs` | The arguments of a trace, with a lifetime `'a` only when it holds a reference (SLM-33) |
| `ShaderRayTracingPipeline` | The pipeline (SLM-34) |
| `Shader::ray_tracing_pipeline` | The creation of a pipeline, in an `impl Shader` block of its own (SLM-34) |
| `Shader::ray_tracing_pipeline_with` | The same, with a closure that changes the builder (SLM-60) |

Every such module gets all of these items, whichever stages it has, apart from the exception of SLM-60. Only the variants of the enumerations follow its entry points, and only the fields and the lifetime of `RayTracingArgs` follow its global parameters. The first entry point of a new stage in a shader therefore changes no type that a program names.

The names `ShaderHitGroup` and `ShaderRayTracingPipeline` differ from `HitGroup` and `RayTracingPipeline` of `slango`, so a program can import the types of both.

The generated code is a layer over the public runtime API. It calls `RayTracingPipeline::builder` and `RayTracingPipeline::trace` of `slango`, so every runtime check still runs (ARCH-17).

On the backend `wgpu`, the items do not exist, by the owner's decision (Section 4.1), and rustc's message for a missing item does not name the cause. For a module that gets the items, the documentation that the macro generates for `Shader` MUST therefore state that they exist only when `slango` has the feature `rhi`. The crate documentation of `slango-macros` MUST state the same, so that a reader of the error finds the reason.

A documentation attribute cannot sit inside a helper macro, so one text serves both backends. Its last paragraph names the items in code spans, because a link would not resolve on `wgpu`:

```text
The items for its ray tracing pipelines, such as `ray_tracing_pipeline` and `RayTracingPipelineOptions`, exist only when `slango` is built with its feature `rhi`.
```

In every module, the documentation of `Shader` also has one paragraph for each kernel with a method, before that last paragraph. Its text depends on whether the kernel uses an acceleration structure:

- For a kernel that uses it: "The method `<method>` returns the kernel `<name>`, which uses an acceleration structure, so the method exists only with the feature `rhi` of `slango`."
- For a kernel that does not: "The method `<method>` returns the kernel `<name>`." The name of the method is a link, because this method exists on both backends.

The generated items meet these Clippy lints in a crate that enables them, and the section `# Lints` of the crate documentation of `slango-macros` states them:

- `clippy::partial_pub_fields` fires where a struct mixes private and public fields. Only the element form of a generated struct does (Section 7.3), so a file without a structured buffer of a structure takes no `#[expect]` of that lint.
- `clippy::exhaustive_structs` and `clippy::exhaustive_enums` fire for the generated items when the Rust module that holds them is public.

SLM-31. The macro MUST generate the enumeration of all six stages, each with one variant for each entry point of the stage and a method `name` that returns the Slang name, so that a misspelled entry point or one of another stage does not compile:

```rust
/// The closest-hit entry points of the module.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ClosestHit {
    /// The entry point `roomHit`.
    RoomHit,
    /// The entry point `sphereClosestHit`.
    SphereClosestHit,
}

impl ClosestHit {
    /// Returns the name of the entry point in the Slang module.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::RoomHit => "roomHit",
            Self::SphereClosestHit => "sphereClosestHit",
        }
    }
}
```

The documentation of the other enumerations is the same sentence with the name of the stage: ray generation, miss, any-hit, intersection, and callable.

The enumeration of a stage without an entry point has no variant, so no value of it exists. Its documentation says so, such as "The callable entry points of the module, which has none, so no value exists.", and its `name` matches on no variant.

The enumerations are not `#[non_exhaustive]`, because they live in the user's crate, where the attribute has no effect. A user who exports the Rust module that holds them therefore exports exhaustive enumerations, to which a new entry point is a breaking change.

SLM-32. `ShaderHitGroup` and `RayTracingPipelineOptions` MUST hold the whole statement of a pipeline as public fields, each with a constructor `new` for what every value needs and one `with_` method for each other field. A program that uses them keeps compiling when a later version adds a field.

`Shader::ray_tracing_pipeline` MUST pass each stated field to the builder of `slango` unchanged, so that every check of the builder applies. The two sizes MUST start as `None`, because no size suits every shader and reflection gives none (Section 3.11), and a pipeline without a stated size fails in `build` with `ErrorKind::InvalidArgument`:

```rust
/// A hit group of a ray tracing pipeline.
///
/// A group names at least one entry point. A group for triangles names a
/// closest-hit entry point, an any-hit entry point, or both, and a group for
/// axis-aligned boxes also names an intersection entry point.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ShaderHitGroup<'a> {
    /// The name of the group, which differs from the name of every other group
    /// and of every entry point of the pipeline.
    pub name: &'a str,
    /// The entry point that runs for the closest hit of a ray.
    pub closest_hit: ::core::option::Option<ClosestHit>,
    /// The entry point that runs for each possible hit of a ray and can reject it.
    pub any_hit: ::core::option::Option<AnyHit>,
    /// The entry point that finds the hits of a ray with a box.
    pub intersection: ::core::option::Option<Intersection>,
}

impl<'a> ShaderHitGroup<'a> {
    /// Returns a hit group named `name` that names no entry point yet.
    #[must_use]
    pub const fn new(name: &'a str) -> Self { /* ... */ }

    /// ...
    #[must_use]
    pub const fn with_closest_hit(mut self, entry_point: ClosestHit) -> Self { /* ... */ }

    // ... with_any_hit and with_intersection
}

/// The entry points, hit groups, and limits of a ray tracing pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RayTracingPipelineOptions<'a> {
    /// The ray generation entry points, at least one.
    pub ray_generation: &'a [RayGeneration],
    /// The miss entry points. The position of an entry point, from 0, is the
    /// index that `TraceRay` takes as `MissShaderIndex`.
    pub miss: &'a [Miss],
    /// The callable entry points. The position of an entry point, from 0, is
    /// the index that `CallShader` takes.
    pub callable: &'a [Callable],
    /// The hit groups, in the order of the shader table. ...
    pub hit_groups: &'a [ShaderHitGroup<'a>],
    /// ...
    pub max_payload_size: ::core::option::Option<u32>,
    /// ...
    pub max_attribute_size: ::core::option::Option<u32>,
    /// ...
    pub max_recursion: u32,
}

impl<'a> RayTracingPipelineOptions<'a> {
    /// Returns the options of a pipeline with the given ray generation entry
    /// points, at least one, no other entry point, and a recursion of 1. The
    /// pipeline also needs both sizes.
    #[must_use]
    pub const fn new(ray_generation: &'a [RayGeneration]) -> Self { /* ... */ }

    // ... with_miss, with_callable, and with_hit_groups, each with a slice
    // ... with_max_payload_size and with_max_attribute_size, each with the bytes
    // ... with_max_recursion with the depth
}
```

`RayTracingPipelineOptions::new` gives empty lists, no sizes, and the recursion 1, which is the default of the builder. Each size has a setter of its own, because two adjacent `u32` arguments of one function could be swapped without an error.

The documentation of the elided fields MUST state these facts, which are those of the setters of `slango::RayTracingPipelineBuilder`, because a mistake in any of them can pass without an error:

- `hit_groups`: The position of a group, from 0, is the index of its record in the shader table. The offset of the hit group of an instance counts in this order, and to it a ray adds `RayContributionToHitGroupIndex` and the index of the geometry times `MultiplierForGeometryContributionToHitGroupIndex`. An order that does not match the offsets of the instances is not detected and gives a wrong image.
- `max_payload_size`: The size in bytes of the largest ray payload, at least 4 and a multiple of 4. Slang reports no size that could check it, and a value that is too small is not valid use of the graphics API and can pass without an error. On Direct3D 12, a payload structure carries `[raypayload]` and an access qualifier on each field.
- `max_attribute_size`: The size in bytes of the largest hit attributes, from 4 to 32 and a multiple of 4. The barycentric coordinates of a triangle take 8 bytes. A value that is too small is not detected.
- `max_recursion`: The depth of `TraceRay` calls. With 1, only the ray generation entry point traces rays, and with 2, an entry point that such a ray runs can trace one more. The value is not checked against the device. Every Vulkan device allows at least 1, and Direct3D 12 allows 31.

The generated code offers no lookup of the position of a hit group. The one order of `hit_groups` is the order of the shader table, which the user also writes into the instances.

SLM-33. `RayTracingArgs` MUST have one public field for every global parameter of the module, by the table of SLM-17 and the naming rules of Section 7.4, whether an entry point uses the parameter or not, because a trace on CUDA fails when an unused parameter is missing, and Vulkan accepts an argument for one (Section 3.11). SLM-50 leaves out some descriptor handles. The struct derives what an arguments struct of a kernel derives, and its documentation is "The arguments of a trace, one field for each global parameter of the module." The documentation of a field says `a ray tracing entry point` where that of a kernel says `the kernel`.

SLM-34. `ShaderRayTracingPipeline` MUST hold the `slango::RayTracingPipeline` and offer `trace`, which sets every argument with the public setter and its literal path and dispatches, and `pipeline`, which returns the pipeline of `slango` for what the typed form does not offer:

```rust
/// A ray tracing pipeline of the module, created by
/// [`Shader::ray_tracing_pipeline`].
#[derive(Clone, Debug)]
pub struct ShaderRayTracingPipeline {
    pipeline: ::slango::RayTracingPipeline,
}

impl ShaderRayTracingPipeline {
    /// Traces `size[0]` by `size[1]` by `size[2]` rays from a ray generation
    /// entry point of the pipeline, without waiting for the device to finish.
    /// An extent of 0 along any axis runs nothing.
    ///
    /// # Errors
    ///
    /// Returns an error of one of these kinds:
    ///
    /// - [`InvalidArgument`](::slango::ErrorKind::InvalidArgument) when the
    ///   pipeline does not name the entry point, when an argument does not
    ///   suit its parameter, or when the size exceeds a limit.
    /// - [`UnsupportedParameter`](::slango::ErrorKind::UnsupportedParameter)
    ///   when the reflected layout of a plain value does not hold the value.
    /// - [`Backend`](::slango::ErrorKind::Backend) when the backend fails.
    pub fn trace(
        &self,
        ray_generation: RayGeneration,
        args: &RayTracingArgs<'_>,
        size: [u32; 3],
    ) -> ::slango::Result<()> {
        self.pipeline
            .trace(ray_generation.name())
            .set("width", args.width)
            // ... one setter for each other parameter
            .bind("accumulation", args.accumulation)
            .tlas("scene", args.scene)
            .dispatch(size)
    }

    /// Returns the pipeline of `slango`, for a trace that sets its parameters
    /// by name.
    #[must_use]
    pub fn pipeline(&self) -> &::slango::RayTracingPipeline {
        &self.pipeline
    }
}

impl Shader {
    /// Creates a ray tracing pipeline and its shader table.
    ///
    /// # Errors
    ///
    /// Returns the errors of
    /// [`RayTracingPipelineBuilder::build`](::slango::RayTracingPipelineBuilder::build),
    /// such as one of the kind
    /// [`Unsupported`](::slango::ErrorKind::Unsupported) when the device offers
    /// no ray tracing pipelines.
    pub fn ray_tracing_pipeline(
        &self,
        options: &RayTracingPipelineOptions<'_>,
    ) -> ::slango::Result<ShaderRayTracingPipeline> {
        let mut builder = ::slango::RayTracingPipeline::builder(&self.module);
        for entry in options.ray_generation {
            builder = builder.ray_generation(entry.name());
        }
        // ... the same loop for miss and callable
        for group in options.hit_groups {
            let mut hit_group = ::slango::HitGroup::new(group.name);
            if let ::core::option::Option::Some(entry) = group.closest_hit {
                hit_group = hit_group.with_closest_hit(entry.name());
            }
            // ... the same for any_hit and intersection
            builder = builder.hit_group(hit_group);
        }
        if let ::core::option::Option::Some(bytes) = options.max_payload_size {
            builder = builder.max_payload_size(bytes);
        }
        // ... the same for max_attribute_size
        let pipeline = builder.max_recursion(options.max_recursion).build()?;
        ::core::result::Result::Ok(ShaderRayTracingPipeline { pipeline })
    }
}
```

The samples of this section show the generated form and are not complete. A comment `// ...`, a body `/* ... */`, or a documentation comment `/// ...` stands for what the text states. In the body of `Shader::ray_tracing_pipeline`, the loop or the `if let` of a stage that the module lacks is absent, because no value of its enumeration exists.

These mistakes stay errors at run time, because the types do not express them: a size that the options do not state, an empty list of ray generation entry points, an empty hit group, two groups of one name, a group named like an entry point, an entry point given twice in one list, one name given in two stages, a size of 0, and a trace from an entry point that the pipeline does not name. A payload size or a recursion that is too small, and hit groups in another order than the offsets of the instances, can pass with no error, as with the runtime API.

The struct of a structure that only the ray tracing parameters use exists on both backends. An element structure gets its two forms by SLM-26 like any other, and a uniform structure gets its one form outside both helper macros (Section 7.1).

SLM-60. For M23, the generated `impl Shader` block MUST also hold the method `ray_tracing_pipeline_with`, which fills the builder from the options as `ray_tracing_pipeline` does, passes it to `configure`, and builds the result:

```rust
pub fn ray_tracing_pipeline_with(
    &self,
    options: &RayTracingPipelineOptions<'_>,
    configure: impl FnOnce(
        ::slango::RayTracingPipelineBuilder<'_>,
    ) -> ::slango::RayTracingPipelineBuilder<'_>,
) -> ::slango::Result<ShaderRayTracingPipeline> {
    // ... the loops and settings in the sample of `ray_tracing_pipeline`
    let builder = configure(builder.max_recursion(options.max_recursion));
    let pipeline = builder.build()?;
    ::core::result::Result::Ok(ShaderRayTracingPipeline { pipeline })
}
```

`ray_tracing_pipeline` MUST call it with the identity, so both create the same pipeline from the same options. The body that the sample of this section shows for `ray_tracing_pipeline` then moves into this method.

When a kernel of the file already has the Rust name `ray_tracing_pipeline_with`, the generator MUST leave the new method out, and `ray_tracing_pipeline` MUST keep the body of the sample. Otherwise, a file that compiled with the release `1.0.0` would fail with a name conflict. A program that needs `configure` for such a file renames the kernel.

A program reaches the pipeline flags and the built-in intersections of `slango` through `configure` (SLO-136 and SLO-137 of `docs/design/slango.md`). The closure reaches every setting of `RayTracingPipelineBuilder`, including those that a later version adds, so the generated types need no copy of each. The cost is that `configure` names a hit group by a string, so a misspelled name compiles and fails in `build` with `InvalidArgument` (SLO-137).

A program that adds an inherent method named `ray_tracing_pipeline_with` to the generated `Shader` of a file with a ray generation entry point compiled before M23 and fails from then on, because Rust refuses two inherent methods of one name. The macro cannot see such a method, so the crate documentation MUST warn that a later version can add methods to the generated types.

### 7.9. Ray Tracing Illustration

This illustration shows the use of the generated API for the shader of the example `path-tracer`. A line marked `// ...` is elided:

```rust
mod path_tracer {
    slango_macros::shader!("../shaders/path-tracer.slang");
}
use path_tracer::{
    Callable, ClosestHit, Intersection, Miss, RayGeneration, RayTracingArgs,
    RayTracingPipelineOptions, ShaderHitGroup,
};

let shader = path_tracer::Shader::load(&device)?;
let pipeline = shader.ray_tracing_pipeline(
    &RayTracingPipelineOptions::new(&[RayGeneration::TracePaths])
        .with_miss(&[Miss::MissBlack])
        .with_callable(&[Callable::ShadeSurface])
        .with_hit_groups(&[
            ShaderHitGroup::new("room").with_closest_hit(ClosestHit::RoomHit),
            ShaderHitGroup::new("sphere")
                .with_closest_hit(ClosestHit::SphereClosestHit)
                .with_intersection(Intersection::SphereIntersect),
        ])
        .with_max_payload_size(36)
        .with_max_attribute_size(12),
)?;
let args = RayTracingArgs {
    accumulation: &accumulation,
    scene: &scene,
    width,
    height,
    sample_index: 0,
    sphere_radius,
};
pipeline.trace(RayGeneration::TracePaths, &args, [width, height, 1])?;
// ... the kernel of the same module, which traces with ray queries
shader.trace_queries()?.dispatch(&query_args, [width, height, 1])?;
```

### 7.10. Rejected Alternatives for Ray Tracing

The pipeline in the input of the macro, such as a block that names the entry points and hit groups, was rejected. It needs a grammar with errors of its own and no support in an editor, a third form of the input beside the two of SLM-9, and one block for each pipeline where a program chooses at run time. It can be added on top of this design later.

Generated constants with the names of the entry points, for use with the runtime builder, were rejected. They are plain strings, so a wrong stage, a forgotten size, and a parameter of the wrong type still fail at run time.

A nested module `ray_tracing` for the generated names was rejected, because the kernels sit at the top level and the check of SLM-19 already reports a conflict at build time.

Items that exist on both backends and return `ErrorKind::Unsupported` on `wgpu` were rejected, because the owner decided that the bindings exist on the backend `rhi` only.

A lookup of every kernel in `Shader::load`, with a public field for each, was rejected, because the load would fail on CUDA for a module whose ray tracing pipeline works there (Section 3.11). A field for some kernels and a method for the others was rejected too, because a new parameter in the shader would then change how a program reaches a kernel.

A constant with a suggested payload size was rejected, because reflection reports too few bytes in some cases (Section 3.11).

### 7.11. Linking With User Modules

Section 7.14 of `docs/design/slango.md` defines the link session, through which a program links modules that its user supplies at run time.

SLM-40. The macro MUST generate two methods of `Shader` inside `rhi_only!`, so that a program can link the embedded shader and keep its typed kernels and pipelines:

- `Shader::link_modules(&slango::LinkSession) -> slango::Result<Vec<slango::LinkModule>>` loads the embedded sources into the session, every imported module included, in the order of SLM-24. The program lists them in `LinkSession::link`, and a user module can import each by its module name.
- `Shader::from_module(slango::Module) -> Shader` puts the typed bindings over a linked module.

When the method of a kernel has one of these names, the macro MUST generate the method of the kernel and leave out only the link method of that name. Release 1.0.0 did not reserve the two names, so a conflict would stop a file that built with it from building. The rule holds on both backends, because the macro does not know the backend of the program (SLM-25).

This illustration links a user module, whose text is in `text`, with the shader of `Shader`:

```rust
let session = LinkSession::new(&device)?;
let own = Shader::link_modules(&session)?;
let user = session.load_from_source("stripes", text)?;
let mut modules: Vec<&LinkModule> = own.iter().collect();
modules.push(&user);
let shader = Shader::from_module(session.link(&modules, &LinkOptions::new())?);
```

`from_module` checks nothing, because `slango` checks each binding at the dispatch against the layout of the linked module (SLM-16, SLM-26). A link-time type of the user that changes the layout of a parameter therefore gives an error and never wrong data. A typed kernel that the module lacks gives the `NotFound` of `Module::kernel`.

On the backend `wgpu`, the macro embeds SPIR-V and no source (SLM-24), and a user module cannot be linked into SPIR-V. The two methods are therefore absent, and a program on that backend links files through the runtime API.

An `extern` type or constant in a file of the macro needs a default. The macro generates the code of each kernel at build time, when no user module exists, and Slang fails there with E45001. The macro generates no code for a ray tracing entry point (Section 5.5), so a missing default that only such an entry point uses may go unreported at build time. Section 7.15 of `docs/design/slango.md` states when the program reports it.

A generic entry point gets no generated item, a ray tracing one included, because its parameters can depend on a type that is unknown at build time. The program names it in a `slango::Specialization` and takes the kernel, or builds the ray tracing pipeline, from the linked module by name.

### 7.12. Batches and Indirect Commands

SLM-55. Beside the methods of SLM-16, each kernel struct MUST have these methods, which set every argument with the public setter and its literal path and then call the method of the same name of `slango::Call`, so that every runtime check still runs (ARCH-17). For a kernel `cull`, the signatures are these:

```rust
impl Cull {
    pub fn record(
        &self,
        batch: &mut ::slango::Batch,
        args: &CullArgs<'_>,
        elements: [u32; 3],
    ) -> ::slango::Result<()>;
    pub fn record_groups(
        &self,
        batch: &mut ::slango::Batch,
        args: &CullArgs<'_>,
        groups: [u32; 3],
    ) -> ::slango::Result<()>;
}

impl Cull {
    pub fn record_indirect<T: ::slango::Element>(
        &self,
        batch: &mut ::slango::Batch,
        args: &CullArgs<'_>,
        indirect: &::slango::Buffer<T>,
        index: usize,
        promise: ::slango::IndirectPromise,
    ) -> ::slango::Result<()>;
    pub fn dispatch_indirect<T: ::slango::Element>(
        &self,
        args: &CullArgs<'_>,
        indirect: &::slango::Buffer<T>,
        index: usize,
        promise: ::slango::IndirectPromise,
    ) -> ::slango::Result<()>;
}
```

`record` and `record_groups` sit where the kernel struct sits, so for a kernel without an acceleration structure they are outside both helper macros (SLM-25). They compile on both backends, because `slango` has the types of a batch on both (SLO-120 of `docs/design/slango.md`). SLO-129 of that design states what each backend and device type offers.

The macro MUST put the two indirect methods of every kernel inside `rhi_only!`, in an `impl` block of their own, because `slango::IndirectPromise` and the methods that they call exist only with the feature `rhi`. The documentation of each kernel struct and of both methods MUST state this, because rustc's message for a missing method does not name the reason.

The methods pass the promise of the caller on, so the generated code holds no unsafe code. The caller makes the promise with the unsafe `IndirectPromise::new`, whose contract RHI-95 of `docs/design/slang-rhi.md` states.

A kernel can have the name of one of these methods. The method of `Shader` that returns the kernel takes that name, while the methods of this section belong to the kernel struct, so the two do not conflict.

SLM-56. `ShaderRayTracingPipeline` MUST have the method `record`, which takes a `&mut ::slango::Batch` and then the parameters of `trace`, sets the arguments as `trace` does (SLM-34), and calls `Trace::record`. Every runtime check of `slango` then still runs (ARCH-17), and a program can record a typed trace without setting its parameters by name.

These methods change neither the interface description nor the encoded snapshot, so they need no new `ENCODING_VERSION` (Section 5.3).

For the structure in which a shader writes the arguments of an indirect command, the macro generates a struct of its own, and the arguments struct of that kernel takes a buffer of it. The parameter `indirect` is generic over its element type, so the program passes the same buffer to the indirect command, and `slango` checks the layout of the element (SLO-123 of `docs/design/slango.md`).

### 7.13. Bindless Resources

This section adds the descriptor handles of M21 to the generated code. The generator MUST find a handle by its declared type, as SLO-115 of `docs/design/slango.md` states, because the type of the layout shows a plain `uint2`.

SLM-50. The generator MUST map a `DescriptorHandle` to the handle type of Section 8.9 of `docs/design/slango.md`, for a parameter of a kernel or of the ray tracing entry points and for the element of a structured buffer:

| Slang parameter | Field type | Set with |
| --- | --- | --- |
| `DescriptorHandle<StructuredBuffer<S>>` or `DescriptorHandle<RWStructuredBuffer<S>>` | `slango::BufferHandle<T>` or `slango::RwBufferHandle<T>`, with `T` the element type of Section 7.2 for `S` | `handle` |
| `DescriptorHandle<Texture2D>`, with a texture that gives `float` values | `slango::TextureHandle` | `handle` |
| `DescriptorHandle<SamplerState>` or `DescriptorHandle<RaytracingAccelerationStructure>` | `slango::SamplerHandle` or `slango::TlasHandle` | `handle` |
| A structured buffer of one of these | `&'a slango::Buffer<H>`, with `H` the handle type | `bind` |

A parameter that is a handle, and a buffer of handles that the code does not use, MUST get no field when the kernel does not use the bindless heap or, for `RayTracingArgs`, when no ray tracing entry point does. Such code needs neither (SLO-117 of that design), and a field would name a value that a device without bindless resources cannot create.

A structure of plain values and handles, as a `uniform` parameter or as the element of a constant buffer or a parameter block, MUST be one field when the code uses the bindless heap, like a structure without handles (Section 7.2). Otherwise its handles get no field, so each other member MUST be a field of its own, such as `frame_exposure` for `frame.exposure`.

Where the code uses the heap, a `DescriptorHandle` of any other type is unsupported input (Section 7.5), and so is a parameter that is an array of handles, because no call can set one (SLO-117 of that design).

SLM-51. A generated struct MUST accept a handle as a field at any depth. The generator MUST refuse an array of handles in it, because no Rust handle matches one (Section 8.9 of that design).

The generator MUST refuse a kernel that uses a structured buffer whose element is or holds a handle without a Rust type or an array of handles, even when the kernel does not use the bindless heap, because the field for the buffer needs a Rust element type. The exception of Section 7.5 covers this refusal.

`FIELDS` MUST list each handle with its Rust type, which names the elements of its buffer. The check of SLM-26 MUST compare that type with the reflected one, because two structures with one Slang name can differ (SLO-115 of that design). The Slang type of the field appears in the messages only.

A handle in Rust holds more than its native value (SLO-113 of that design), so it is larger than the 8 bytes that the shader reads. These rules of Section 7.3 therefore change for a struct that holds a handle:

- The struct has no padding for its gaps, and no assertion compares its size and offsets with the layout. `write_bytes` and `read_bytes` place each field at its reflected offset, and the check of SLM-26 compares these offsets at the call. The generated code MUST take the alignment of a handle as 4 (SLO-113 of that design), because its offset need not be a multiple of 8.
- The struct does not implement `Default`, because a handle of zeros would name a descriptor that no table issued.

SLM-52. The arguments struct of a kernel whose code uses the bindless heap MUST have the field `resources: &'a slango::ResourceTable`, and so MUST `RayTracingArgs` when a ray tracing entry point uses it. The generated dispatch MUST pass it to `resources`, so that a program cannot forget the table that such a kernel needs (SLO-116 of that design). A parameter whose Rust name is also `resources` is then a name conflict (SLM-19).

A program with several tables for one call uses the runtime API.

SLM-53. The interface description MUST show a handle with the type of its resource, as a parameter, as an element, and as a field. For a type that no Rust handle names, such as a texture other than a `Texture2D` of `float` values, it holds only the Slang name. It MUST also record whether each kernel and ray tracing entry point uses the bindless heap, because SLM-50 and SLM-52 depend on it. `ENCODING_VERSION` MUST be 5, because the handles change the bytes of the encoding (Section 5.3), and a load could otherwise decode old bytes wrongly.

SLM-54. Every generated item that names a handle or a resource table MUST sit inside `rhi_only!`, because the backend `wgpu` runs no kernel that uses a handle (Section 6.11 of `docs/design/slango.md`). `precompile_file` MUST describe such a kernel instead of refusing it, as it does for an acceleration structure (SLM-27), because the macro reads the interface with its own copy of `slango`, which has the backend `wgpu`.

The encoded snapshot MUST hold such a kernel, so that the load on the backend `wgpu` rejects that kernel alone and `Shader::load` works for the others, as it does for a kernel that uses an acceleration structure (Section 5.5).

These tests cover the section:

- Unit tests of `slango-codegen` for each row of SLM-50, a kernel that ignores a handle and gets no field for it, a struct with a handle at an offset that is not a multiple of 8, a plain `uint2` that does not become a handle, the field `resources` and its conflict, the place inside `rhi_only!`, and a structure that only handles name, which is generated once for any number of handles.
- Unit tests of the exception of Section 7.5 for a kernel that takes handles, beside a kernel that keeps its method on both backends: each handle without a Rust type, in `a_handle_without_a_handle_type_is_a_compile_error_with_the_feature_rhi_only`, and a texture beside a handle in a buffer inside a uniform structure, in `a_handle_in_a_buffer_inside_a_uniform_structure_is_accepted_when_the_buffer_has_a_struct`. The second test also accepts the buffer without the texture.
- `ffi` tests of `__private` in `slango` for the description of each type of handle, with both layouts of the elements of its buffer, and for 40 levels of buffers that two handles each name, which `Interface::pointees` lists once each.
- A snapshot of a shader with handles.
- `gpu` tests of the examples package on the backend `rhi`, which run a kernel and a dispatch of rays with handles through the typed bindings, with the helper of SLO-119 of `docs/design/slango.md`.

## 8. Errors

`slango-macros` has no error type, because a procedural macro crate exports only macros. It turns every failure into a compile error (SLM-14).

SLM-20. `slango-codegen` MUST have one public error type `Error` with the alias `Result`, as ERR-1 defines, with the kinds `Io`, `Compile`, `Unsupported`, and `NameConflict`, so that a build script can tell a wrong path from a mistake in the shader.

`ErrorKind` is `#[non_exhaustive]`, and its kinds cover these cases:

- `Io` covers a file that cannot be read as text, with the error of `slango` as its source, which holds the error of the operating system. It also covers a relative path that cannot be made absolute (SLM-1), which has no source and holds the text of the operating system itself.
- `Compile` covers an error of `slango` of any kind that the other bullets do not name, such as a file that does not compile, with that error as its source. It also covers a cycle of imports and a description without a module (SLM-24), which have no source.
- `Unsupported` covers every case of Section 7.5, apart from the exception that it states. An error of `slango` of the kind `UnsupportedParameter` or `Unsupported` is among them and is the source. A refused ray tracing entry point has this kind (SLM-28).
- `NameConflict` covers the conflicts of SLM-19 and a Slang name that gives no Rust identifier (Section 7.4).

`Error::report` returns the text of the error followed by one line `caused by:` for each cause, and the macro reports that text (SLM-14).

At run time, generated code returns `slango::Error`. A load of an encoded snapshot of another version gives `InvalidArgument` (SLM-7), a buffer of a generated struct whose fields differ from the reflected structure gives `InvalidArgument` (SLM-26), and every other mistake at a dispatch gives the error that `slango` gives for the same call by name. The method of a kernel that the device rejects, and `Shader::ray_tracing_pipeline` on a device without ray tracing pipelines, give `Unsupported`.

## 9. Threading

SLM-21. `Shader`, every kernel struct, every arguments struct that holds a reference to a type of `slango`, and the generated `ShaderRayTracingPipeline` MUST be neither `Send` nor `Sync`, with no implementation and no marker of their own. They hold `slango` types or references to them, which are neither (SLO-17 of `docs/design/slango.md`), so the compiler derives the absence of both. Compile-time assertions in the tests of `slango-macros` check both traits for each of the three kinds of generated type that both backends have, and those of the examples package for `ShaderRayTracingPipeline` and `RayTracingArgs` (CONC-9), as Section 10 states.

The stage enumerations, `ShaderHitGroup`, and `RayTracingPipelineOptions` hold plain data only, so they are both `Send` and `Sync`. The generated structs of Slang structures hold plain data only and stay `Send` and `Sync`, as the hidden trait `StructElement` requires. The macro starts no thread.

## 10. Tests

`slango-codegen` has pure unit tests in `src/emit/tests.rs`, in `src/emit/structs/tests.rs`, and in the modules `names` and `error`. They build interface descriptions by hand and check the tokens of the pure step with plain assertions, some after formatting the generated code with `syn` and `prettyplease`. They run natively, and Miri does not run them (Section 3.9). They cover:

- Each row of SLM-17, the documentation of read and read-write buffers, a kernel with no parameters, the tracking of every file read, and a path that is not UTF-8.
- The element form of SLM-18 with its padding, assertions, and `new`, the exact code of `write_bytes` and `read_bytes`, a gap between fields, an array read at its stride, and a nested structure.
- A structure emitted once for two kernels and a nested use, the uniform form with its leaves set by path, as the one argument of a constant buffer, and without leaves, and an element that is also a uniform value in either order.
- `Default` for every struct, and `Eq` and `Hash` for the structs without an `f32`.
- A method for every kernel, and the `compile_error!` for each included file, on the backend `rhi` only.
- A kernel that uses an acceleration structure and has an unsupported parameter, beside saxpy, in `an_unsupported_parameter_beside_an_acceleration_structure_leaves_the_other_kernels`. The one `compile_error!` is on the backend `rhi` only, no item names the kernel, and the method of saxpy stays on both backends.
- An unsupported global parameter of a module with ray tracing items and no kernel, in `an_unsupported_parameter_of_a_trace_is_a_compile_error_with_the_feature_rhi_only`. The one `compile_error!` is on the backend `rhi` only, and the generated code has no `RayTracingArgs`.
- An unsupported global parameter that a kernel without an acceleration structure shares with a kernel that uses one, or with the ray tracing items, in `an_unsupported_parameter_that_a_plain_kernel_shares_with_rhi_only_items_is_an_error`. The generation fails with the kind `Unsupported`.
- An acceleration structure and a byte-address buffer that the kernel does not use, directly in a uniform structure and in a buffer inside one, in `an_unused_resource_at_any_depth_inside_a_uniform_structure_is_left_out`.
- Two kernels that share a uniform structure with an acceleration structure, which only one of them uses, in `a_kernel_that_does_not_use_the_acceleration_structure_of_a_uniform_structure_is_generated`. The kernel that uses it is refused on the backend `rhi` only, and the other keeps its method on both backends.
- The structures that no generated item needs (Section 7.3), which the module `src/emit/structs/declared.rs` collects. The cases are the values and the elements of a kernel and of ray tracing items that are left out, a structure beside a handle in an unused buffer, and a structure that gets no struct because of a resource, a handle, its size, its name, or a structure that it holds. They also cover a Rust name that passes to the next structure, a buffer without a field, and a value that gets the element form or keeps the uniform form.
- The conversion of names, raw keywords, each conflict of Section 7.4, each unsupported case of Section 7.5, with a resource one level and two levels deep in a uniform structure, and the lint exception of a `new` with more than seven arguments.

The module `ffi` of its integration-test binary `tests/codegen/` (TEST-10) compiles the test shaders under `tests/codegen/shaders/` with Slang. It compares the formatted expansion with `insta` snapshots of these shaders:

- saxpy.
- A shader with a named constant buffer, a texture, a sampler, a uniform array, a `bool`, `int4` and `float4` buffers, a matrix, and two kernels.
- A structure element with padding.
- A nested structure that two kernels use.
- A uniform structure beside an element that is also used as a uniform value.
- A global acceleration structure with one kernel that uses it and one that does not.
- From M20, a kernel with a texture of each shape and a read-write texture (SLM-45).
- A file with only ray tracing entry points.
- The shader of the example `path-tracer`, which the test reads from `examples/shaders/`.

Before formatting, the tests replace each path of a file read with `<shaders>/` and the file name, and the encoded snapshot with `b"<encoded snapshot>"`. So the snapshots do not depend on the machine, the checkout, or the SPIR-V of the Slang of the build.

Further `ffi` tests of `slango-codegen` check:

- The absolute paths and the embedded encoding that `generate` emits, and the files read for a shader with an `import`.
- A relative path given to `generate`, which gives the same tokens as the absolute path and names every file read by an absolute path. The recorded Slang returns absolute paths itself, so this test passes without the resolution of `generate` as well.
- The empty path, which cannot be resolved against the working directory, a missing file, and a directory, which fail with kind `Io`.
- A Slang error with Slang's message.
- A shader that includes files in each way, in `includes.slang`, whose expansion holds one `compile_error!` for each file, which names it, and an `import` through a path with `..` and through a symbolic link, which is no include.
- A `float3` buffer and a `double` uniform.
- A field of each unsupported kind that a shader can declare, `bool`, a matrix, `float3 a[2]`, `half`, and `double`, with each message.
- A structure that inherits from another, as an element, as a uniform, and behind a handle, with the message.
- Two structures of one name in two namespaces, with the conflict.
- A kernel with a byte-address buffer that it does not use, in `byte_address.slang`, which gets a method outside both helper macros and no field for the buffer, and one that uses such a buffer, in `byte_address_used.slang`, which fails with kind `Unsupported`.
- A kernel that uses a pointer, in `pointer.slang`, which fails with kind `Unsupported`.
- A kernel that uses two parameters with one path, in `shared_name.slang`, which fails with a cause that names the kernel and the path.
- A texture in a constant buffer inside a structure that also holds a value, in `texture_beside_value.slang`, and the same structure without the value but beside a global `uniform float`, in `texture_beside_global_value.slang`. Both fail with kind `Unsupported`.
- A kernel with a `Tuple` parameter, in `tuple.slang`, which fails with kind `Unsupported` and a cause that names the parameter and the kernel.
- The structs of a kernel that is left out, in `refused-kernel.slang`, which the test reads from `crates/slango-macros/tests/macros/shaders/`, so that one shader serves both crates.

`slango-macros` has unit tests of the parser of its input in `src/lib.rs`, and one integration-test binary, `tests/macros/`:

- The module `bindings` calls the macro. It resolves `shaders/saxpy.slang` from `tests/macros/bindings.rs` and `../shaders/scale.slang` from `tests/macros/bindings/nested.rs` (SLM-10). It also calls the second form of SLM-9 with a doc comment and the visibility `pub(crate)`, and with a `#[cfg]` that leaves the module out.
- The module `build_script` tests the logic of the build script against a fake environment (Section 6.3).
- The module `structs` checks the round trip of `write_bytes` and `read_bytes` for generated structs over many seeds, the rejection of bytes of another length, and that `write_bytes` puts each scalar at the `offset_of!` of its field, nested fields included, and zero in the padding. It also checks that `Default` gives zeros and that a struct without an `f32` is the key of a hash set. One test creates the structs of `refused-kernel.slang`, whose kernel `shade` is left out.
- The module `ffi` runs trybuild with one passing case and with compile-fail cases for a Slang compile error, an unsupported parameter, an unsupported `bool` field, a name conflict, input that is no string literal, a string literal with a suffix, a malformed second form, a failure of a file that the second form names, and the two ray tracing cases below. The expected text of a Slang error contains Slang's messages, so a move of the recorded Slang can change it (SLM-22).
- The module `bindings` also asserts SLM-21 on the generated code of `saxpy.slang`. Six uses of the macro `assert_not_impl!` assert that the generated `saxpy::Shader`, the kernel struct `saxpy::Saxpy`, and the arguments struct `saxpy::SaxpyArgs<'static>` each implement neither `Send` nor `Sync`. The macro has a file of its own, `tests/macros/assert_not_impl.rs`, which the examples test binary includes with `#[path]`. Each use is a `const _` item that declares a helper trait with one implementation for every type and a second for every type that implements the trait under test. Naming an item of the helper trait for the type is then ambiguous when the type implements that trait, so the test binary fails to compile.
- The assertions are not trybuild cases, because the expected text of a trybuild case holds the notes of error E0277 as one rustc version words them, and the latest stable rustc, which CI installs, can word them differently. They depend on no compiler message, so they also cover `Shader` and the arguments struct, whose notes pass through private fields of `slango`. They are not doctests either, because a doctest cannot resolve the relative path of the macro.
- The module `ffi` also compares the size, stride, and field offsets of generated structs with what `precompile_file` reflects. They cover tail padding, a gap between fields, arrays, nested structures, and a `new` of eight arguments.
- The module `gpu` runs saxpy through `dispatch` and through `dispatch_groups` with a count that stops inside the last group, against values computed on the CPU. It also runs a kernel over a buffer of particles with a nested structure, a uniform structure `Step` that nests the structure `Wind`, and a uniform `Motion` that the element form of `Motion` serves. It compares the whole buffer exactly with values computed on the CPU. Two more tests run the kernels of `names.slang`, whose names hold capitals and acronyms, through their generated names, and a shader that includes files, `includes.slang`, on the backend `wgpu`.

The generated code runs on the backend `rhi` in the tests of the examples package, not of `slango-macros`, because a test build of `slango-macros` cannot keep the macro's copy of `slango` apart from the copy of its tests (Section 4.3):

- The `gpu` tests of `slango-macros` run on the backend `wgpu` in every recipe that runs them. They also bind generated structs to kernels whose fields differ in type only, with the shaders `float-fields.slang`, `int-fields.slang`, `narrow-vector.slang`, and `wide-vector.slang` under `tests/macros/shaders/`, and check that only a struct with the same type in each field binds.
- The module `gpu::generated` of the examples test binary, in `examples/tests/examples/gpu/generated.rs`, calls the macro on `saxpy.slang`, `particles.slang`, `layouts.slang`, and `imports.slang` of `slango-macros` by a relative path, so that one set of shaders serves both packages. Its tests run on the build's backend through the helper of SLO-43 of `docs/design/slango.md`, so `test-rhi` runs them on the backend `rhi` (TOOL-53 of `docs/design/tooling.md`). They cover saxpy through `dispatch` and `dispatch_groups`, the particle kernel with nested structures, a kernel over the five structures of `layouts.slang` whose layouts differ between the backends, the size of `Particle` and `Nested` for the build's backend, 48 and 80 bytes on `wgpu` and 32 and 48 bytes on `rhi`, the two refusals of a field of another type with the same four shaders as `slango-macros`, and a shader that imports `my_helpers` from `my-helpers.slang`, which imports `base_math` from `base-math.slang`, which checks the order of SLM-24 with file names that differ from the module names. A test of `blocks.slang` passes constant buffers as one struct each and others as one field for each member (Section 7.2). One more test runs the kernel of `byte-address.slang`, which declares a byte-address buffer and does not use it, through its method. With the feature `optix`, another checks on a CUDA device that `Shader::load` works for that file and that the method returns `Unsupported`.
- The test `ffi::included_files` of the examples test binary builds the target `includes` of the examples package, in `examples/tests/includes/main.rs`, with the feature `rhi` in a nested offline run of Cargo. The target calls the macro on a shader that includes files, and the test expects exactly one error for each of the two files. The target sets `test = false`, so no other build compiles it as a test. `test-rhi` runs the test.
- The example `typed-kernel`, whose structure `Particle` has 4 bytes of tail padding on the backend `wgpu` and none on the backend `rhi`, runs on both backends through its `gpu` test.
- The tests of the tokens of `slango-codegen` check both helper macros, that no item of one backend sits outside its helper, both forms of each element struct with `FIELDS` and nested paths, a packed layout without padding, a missing or different packed layout, and the embedded sources in their order, with names that differ from the file names, a cycle, and no module. Its `ffi` tests check the `include_str!` tracking, the modules of `imports.slang` with the shader last, and the packed layouts of `nested.slang` against `slangc -force-glsl-scalar-layout`.
- Its snapshot tests format the items inside each helper call as items with the test-only module `src/emit/pretty.rs`, which the integration test includes with `#[path]`, so that the snapshots stay readable. They redact the paths of modules as well as the paths of files read.
- The unit tests of `__private` in `slango` check the fields of a struct, nested paths and field types, and the description with its modules and packed layouts, and its `ffi` tests check that the packed `Particle` is 24 bytes and that the modules of `two_kernels.slang` are `helpers` then `two_kernels`. The unit tests of `call` check that a struct of an equal stride with a field elsewhere or of another type fails the check of SLM-26 and that matching fields bind.
- Every test of `gpu/precompiled.rs` of `slango` runs on both backends through `load_embedded`, with a `Particle` of the stride of each backend. It checks a struct of the right stride with its fields elsewhere, the encoding version on `wgpu` only, and, on `rhi`, an embedded module without a source and embedded sources at paths that do not exist.

On the vendored route, `test-vendored` runs only the modules `bindings` and `structs` of `slango-macros`, with only its feature `vendored` (Section 4.3). It compiles the whole test binary `macros`, so it checks the compile-time assertions of SLM-21 there as well. The trybuild cases of `ffi` cannot run there. trybuild passes the features of the crate under test to the project that it generates, but not those of its development dependency `slango`, so the `slango` of that project takes the dynamic route and stops without `VULKAN_SDK`. That is a limit of the test harness, not of the crates. The `gpu` tests do not run on the vendored route either.

A missing file is no trybuild case, because its expected text would hold an error message of the operating system that differs on Windows, and the `ffi` test of `slango-codegen` covers it. The comparison with `precompile_file` uses the description of `slango`, so a wrong description that is consistent with itself passes it. The `gpu` test is the independent check of the stride, through the stride check of `bind`.

The inputs of the `gpu` tests are dyadic rationals, so an adapter with or without fused multiply-add gives the same bits.

`slango` has these tests of the changes of Section 5:

- Unit tests and `gpu` tests of SLM-5 for each kind of mismatch of a scalar or vector element, and for a built-in element of the same stride bound to a structure.
- Pure tests of the encoding. They decode every record and variant of the snapshot back to itself, including uniform buffers with arrays, immediates, sampled and storage textures of every shape, samplers of both kinds, handles of each type, and render records, and reject every truncation of an encoding.
- Pure tests of the list `pointees`, whose encoding grows linearly with the number of its types. A handle that names its own type, a later one, or a missing one does not decode, and neither does a list of more than 128 types.
- A pure test that sets each byte of an encoding to 0 or 255 and checks that it either fails to decode or decodes to a snapshot that encodes to the same bytes.
- A test that pins the bytes of the encoding to `ENCODING_VERSION`, which guards the version rule of Section 5.3.
- An `ffi` test that compiles each test shader of `slango` with `precompile_file` and checks that the decoded snapshot equals the snapshot that `Device::load_module` builds, render records included.
- `gpu` tests that run kernels from an embedded load and give the same results as a load from source, on both backends. No test draws from an embedded module.

The pure tests of the encoding use generated variants and exhaustive sweeps, not property tests with regression files as TEST-9 of the coding standard asks, because they need no new dependency.

The example `typed-kernel` of the examples package, at `examples/src/bin/typed-kernel.rs`, calls the macro on its own shader `examples/shaders/particles.slang`. The shader has one kernel, `advance`, which takes a structured buffer of the structure `Particle`, a structured buffer of `float`, and three plain values. The stride of `Particle` is 32 bytes, which leaves 4 bytes of tail padding.

The macro embeds the shader when the example builds, so the example takes no file argument and rejects every argument other than `-h` or `--help`. It dispatches through the generated arguments struct, reads both buffers back, and prints them.

It exits with a failure status when a result differs from the values that it computes on the CPU. Every input is dyadic, so every result is exact on every adapter.

Its tests in `examples/tests/examples/` are:

- In `gpu.rs`, a `gpu` test that runs the example, checks that it succeeds and that standard error starts with `running on `, and compares standard output with the `insta` snapshot `examples__gpu__particles.snap`.
- In `ffi/typed_kernel.rs`, `ffi` tests that check the usage text for `-h` and `--help` and the failure for an argument.

No automated test covers the rebuild after a change of an imported file, because the test would have to change a shader between two nested runs of Cargo. Section 3.4 states the behaviour.

The crate-level example of `slango-macros` is a `text` block. In a doctest, the macro receives the documented source file, such as `crates/slango-macros/src/lib.rs`, and resolves the path against its directory by SLM-10.

So the path of the example does not resolve there, as Section 7.5 of `docs/writing-documentation.md` permits.

The `gpu` tests of saxpy in `tests/macros/gpu.rs` of `slango-macros` run the bindings that the module `bindings` generates with the same call on the same shader.

So they are the compiled example of the same use that the writing guide asks for. The example `typed-kernel` is a further compiled use, with another shader.

The ray tracing bindings and the kernels of Section 7.7 have these tests:

- `ffi` tests of `slango` check the interface description of a module with every stage and a kernel, of a module without some stages, and of a kernel that uses an acceleration structure and one that does not. They check the refusal for each cause of SLM-28 with its text, and that a module without a ray generation entry point still gets a description when it holds any of these causes, the buffer of the shader record in a module without a kernel. They also check that the error names the first refused entry point of a module whose first entry point is usable, and that an acceleration structure that the first entry point leaves unused counts as used.
- One more `ffi` test of `slango` compares the paths, kinds, and types of the ray tracing parameters with those of the walks on SPIR-V with the scalar layout, DXIL, and PTX. It ignores their order, which follows the bindings of each target. Its shader holds a parameter block, a nested constant buffer, and a parameter of an imported module. Reflection alone needs neither DXC nor NVRTC.
- Unit tests of `slango-codegen` check the names of Section 7.8, each of its conflicts of Section 7.4, that the types are the same whichever stages the module has, that the builder gets only the stages that the module has, a module without a ray generation entry point, the parameter of an acceleration structure, used and unused (SLM-29), and that no ray tracing item sits outside `rhi_only!`. Two `insta` snapshots of the module `ffi` of `tests/codegen/` cover `ray_tracing.slang`, which has only ray tracing entry points, and the shader of the example `path-tracer`. The second compiles `examples/shaders/path-tracer.slang` itself, so a change to that shader can change the snapshot. Both snapshots cover `ray_tracing_pipeline_with` (SLM-60).
- Two compile-fail cases of trybuild in `slango-macros` cover a ray generation entry point with a `uniform` parameter of its own, and a kernel `miss` whose generated name conflicts with the enumeration `Miss`.
- A `gpu` test of `slango-macros` on the backend `wgpu` loads a file with ray tracing entry points and a global acceleration structure and runs a kernel that does not use the structure. It also checks that `Module::kernel` returns `Unsupported` for the kernel that uses it.
- `gpu` tests in `examples/tests/examples/gpu/generated/ray_tracing.rs` on the backend `rhi` take their device through the helper `ray_tracing_device` (SLO-56 of `docs/design/slango.md`). They compare a typed trace with the same trace through the runtime API, with a hit group for triangles, one for boxes, an any-hit entry point, and a callable entry point. The arguments hold a structured buffer of a structure, a `cbuffer`, a texture, a sampler, and a parameter of an imported module. The shader is `hit-groups.slang` of `slango-macros`, which imports `surface_tints` from `surface-tints.slang`. Beside its `cbuffer`, that shader has no global uniform, because the two together fail or give wrong results on Direct3D 12 (RKB-2 of `docs/design/slang-rhi.md`). They also run both kernels of `ray-tracing.slang` through their methods, one of them with ray queries. One test creates a pipeline through `ray_tracing_pipeline_with` and traces with it (SLM-60).
- A `gpu` test there with the feature `optix` checks on a CUDA device that `Shader::load` and a typed trace work for a module whose kernel method returns `Unsupported`. Its structured buffer has a structure with the same layout on CUDA as in the generated struct. A second test checks that a buffer of a structure with another layout there fails to bind with `InvalidArgument` (Section 14.6). Both skip or fail under the conditions of SLO-63 of `docs/design/slango.md`.
- Compile-time assertions in the same file check with `assert_not_impl!` that the generated `ShaderRayTracingPipeline` and `RayTracingArgs` are neither `Send` nor `Sync`.
- The example `path-tracer` uses the typed bindings in both modes, so its `gpu` tests run them on lavapipe and on WARP in CI. `check-rhi` runs Clippy on its expansion and builds the documentation of the examples package with warnings denied. That build misses broken links in the generated documentation, which `check-rhi` finds in the snapshots of `slango-codegen` (TOOL-53 of `docs/design/tooling.md`).

For SLM-40, a `gpu` test on the backend `rhi` links a user module with an embedded shader that imports another module, and dispatches a typed kernel of the result. It also checks the error of a typed dispatch whose parameter has another layout in the linked module. Another `gpu` test, `a_typed_kernel_with_the_code_of_a_user_records_into_a_batch` in `examples/tests/examples/gpu/generated/linking.rs`, records a typed kernel of a linked module into one batch, directly and indirectly, and checks values that only the user's code gives.

Unit tests check that both methods of SLM-40 sit inside `rhi_only!`, that the method of a kernel replaces the link method of the same name, and that a generic entry point gives no kernel. Another test compiles the bindings of a file whose kernels take both names.

The methods of Section 7.12 have these tests:

- Unit tests of `slango-codegen` check that each kernel has the four methods of SLM-55 with every argument set, including a kernel without parameters. They check that `record` and `record_groups` of a kernel without an acceleration structure sit outside both helper macros and the two indirect methods inside `rhi_only!`, that all four sit inside `rhi_only!` for a kernel that uses an acceleration structure, and that the ray tracing pipeline has `record`. The snapshots of the expansions show the methods.
- The module `bindings` of `slango-macros` asserts at compile time the signatures of `record` and `record_groups` on the backend `wgpu`, for the kernel of `saxpy.slang` and for one of `texture-batches.slang` with a texture, a sampler, and a read-write texture. It also compiles the bindings of `record-kernels.slang`, whose kernels have the Rust names `record`, `record_groups`, `record_indirect`, `dispatch_indirect`, and `t`, and of `record-rays.slang`, which has a ray generation entry point beside a kernel `record`.
- `gpu` tests in `examples/tests/examples/gpu/generated/batches.rs` on the backend `rhi` record two typed kernels into one batch and check that nothing runs before the submission. They also record a typed kernel that writes the arguments in its generated struct and a typed kernel that runs indirectly with them in the same batch, repeat the indirect command as a submission of its own, and compare the values with the expected ones. In a third test, one typed kernel writes a texture and the next one samples it with a linear filter in the same batch. The fourth test, `kernels_with_the_names_of_the_recording_methods_run_through_their_methods`, runs the five kernels of `record-kernels.slang`. Each kernel with the name of a method runs through that method, such as the kernel `record` through `record`, and the kernel `t` runs through `record_indirect`.
- The `gpu` test of the typed trace in `ray_tracing.rs` of the same directory also records the trace into a batch and compares the results with those of the single trace. For `record-rays.slang`, the file only checks two signatures at compile time: that of `ShaderRayTracingPipeline::record`, and that of `Shader::record`, which returns the kernel. No test traces its rays.

Every payload structure of a test shader carries `[raypayload]` with access qualifiers, because DXC requires the attribute (Section 3 of `docs/design/slang-rhi.md`).

No test covers the message of rustc for a missing item on the backend `wgpu`. A trybuild case would compare the wording of one rustc version, and a doctest cannot resolve the relative path of the macro.

The tests on a CUDA device compile with the feature `optix` of the examples package (Section 13.10 of `docs/design/slango.md`), which `check-rhi` and `test-rhi` pass (TOOL-60 of `docs/design/tooling.md`). They take their device through the helper `optix_device` of `examples/tests/examples/common.rs`.

The helper finds out through `slango` alone that no CUDA adapter exists, because the examples package does not depend on `slang-rhi`. It selects an adapter by the empty name, which every adapter matches, so `ErrorKind::NoAdapter` without a source means that the list of adapters is empty.

With a source, the kind means that slang-rhi cannot list the adapters or cannot create the device of a listed one, and the helper fails the test. The default selection cannot serve, because it returns `NoAdapter` with a source both for an empty list and for a device that fails to open.

SLM-22. An agent that moves the recorded Slang MUST run the compile-fail tests and update their expected text in the same change, because that text contains Slang's messages.

A new Slang can therefore fail the tests with no change to the macro.

## 11. Assumptions to Confirm

Each row is a statement that this design relies on and that is not yet established. A section that relies on one cites its identifier.

The change that confirms or corrects it states the result in Section 3 and in the section that relies on it, and removes the row. An identifier is never reused.

| Identifier | Assumption | What depends on it | Where it is confirmed |
| --- | --- | --- | --- |
| SLMA-3 | An exact version requirement on `slango` makes Cargo resolve the user's `slango` to the same version | SLM-2 | A build of a crate that depends on `slango-macros` and `slango` from crates.io, once crates.io holds a second version of `slango` |
| SLMA-5 | The rpath alone, without `DYLD_LIBRARY_PATH`, lets the macro library load on macOS | SLM-12 on macOS | A macOS build with no library path set, which CI does not run |
| SLMA-7 | For every element structure that a generated struct supports, whose fields are 32-bit scalars, vectors, arrays whose stride equals the size of their element, and such structures (Section 7.3), the layout of DXIL equals the scalar layout of SPIR-V in size and in every field offset, beyond the structures that were tested. The structures of the tests and every type compared by reflection agree, and their `gpu` tests passed on WARP (Section 3.9) | SLM-26 on D3D12 for an untested structure | A `gpu` test on WARP of each new shape of structure, where the check of SLM-26 fails a mismatch. If a structure differs, the macro reflects the packed layout from a session with the DXIL target where `dxcompiler` is available, or the design records the structures that bind on Vulkan only |

## 12. Open Questions

| Identifier | Question | Answered by |
| --- | --- | --- |
| SLMQ-1 | Should a Cargo feature of `slango` remove `slang-compiler` at run time, so that a program with only precompiled modules needs no Slang library, and what does `load_module` do without it? | A later milestone, not assigned |
| SLMQ-2 | Should `slango` re-export `shader!` behind a feature? | The owner of the project, in a milestone not assigned yet |
| SLMQ-5 | A buffer of scalars or arrays, such as `[f32; 4]`, still binds to a structured buffer of a structure by its stride alone, whatever the fields of the structure are, while a generated struct is checked field by field (SLM-5, SLM-26). Should the check refuse a plain element type for a structure, which breaks a user of the runtime API who binds such a buffer today, or stay as it is and keep the gap documented? | The owner of the project, in a milestone not assigned yet |

An identifier is never reused.

## 13. Security Considerations

The threat model treats the `.slang` file, the files it imports, and the path in the macro call as trusted input from the crate that calls the macro, as Hard Rule 14 of `AGENTS.md` states. The macro runs Slang inside rustc with the privileges of the build.

Neither crate has unsafe code (SLM-4), and `slango` keeps none (SLO-2 of `docs/design/slango.md`). So a wrong `StructElement` implementation or a corrupt encoded snapshot can produce wrong bytes or an error, never undefined behaviour (Section 5.4).

The build script of `slango-macros` writes nothing and reaches no network, and adds the SDK's library directory to the macro library's rpath (SLM-12). With the feature `vendored`, the build of the macro's copy of Slang runs the build scripts of `slang-src`, `slang-compiler-sys`, and `slang-glslang-sys`, whose design documents state their security considerations. The new dependencies are widely used crates under licences that the allow-list admits, fixed by `Cargo.lock` and checked by `cargo-deny` (SLM-3).

These attacks are out of scope, because the user chose the input: a malicious shader, a shader that reaches a defect of Slang, and a `.slang` file outside the crate that a relative path names.

The residual risk is a defect in Slang that corrupts memory inside rustc during an expansion. Another is a library planted in the SDK's library directory, which the rpath lets rustc load, as the library path of the recipes already does.

## 14. Operational Considerations

### 14.1. Cargo Features and Environment Variables

Each crate has one Cargo feature, `vendored`, off by default, which it forwards to the crate below (SLM-23). The build script of `slango-macros` reads `VULKAN_SDK`, which sets the rpath (SLM-12).

Building a crate that uses the macro needs what building `slango` needs, once for the macro's copy of Slang and once for the program's (Section 17.1 of `docs/design/slango.md`). Without the feature on `slango-macros`, the macro's copy needs the Vulkan SDK at `VULKAN_SDK` and libclang. With it, the macro's copy is built from source through `slang-src`, which has no environment variable of its own and keeps its clone and the built libraries in the shared folder that both copies use (Section 9 of `docs/design/slang-src.md`).

### 14.2. Platforms and Minimum Supported Rust Version

CI builds and tests both crates on Linux, Windows, and macOS. On macOS, the CI job also sets `DYLD_LIBRARY_PATH`, so it does not show that the rpath alone suffices (Section 3.3, SLMA-5).

`Span::local_file` needs Rust 1.88.0, and every new dependency declares 1.88 or less, below the workspace's minimum supported Rust version (MSRV) of 1.99.

### 14.3. Failure Modes

| Failure | Reported as | Recovery |
| --- | --- | --- |
| The Slang library is not on rustc's library path, such as on Windows without the SDK on `PATH` | `E0463: can't find crate for 'slango_macros'` | Set `VULKAN_SDK` before the first build on Linux and macOS, or put the SDK's library directory on the path |
| `VULKAN_SDK` is unset in a build in which the macro's copy of Slang is not vendored | The build script of `slang-compiler-sys` fails | Install the Vulkan SDK of the recorded Slang and set `VULKAN_SDK`, or enable `vendored` on `slango-macros` and on `slango` (Section 4.3) |
| The `.slang` file does not compile or cannot be read | A compile error at the path literal with Slang's text | Fix the shader or the path |
| A parameter or field is not supported | A compile error at the path literal that names it, on the backend `rhi` only under the exception of Section 7.5 | Change the shader, or use the runtime API |
| A kernel uses two parameters with one path | A compile error at the path literal that names the kernel and the path (Section 5.2) | Rename one of them |
| Slang aborts during an expansion | rustc exits with `SIGABRT` after one line on standard error | Report it as a defect of Slang (Hard Rule 14) |
| naga rejects the embedded SPIR-V | `UnsupportedShader` at `Shader::load` | Build with the Slang of the Vulkan SDK, or enable `vendored` on `slango-macros`, so that the macro's copy of Slang has the loader of `slang-glslang-sys` (Section 3.6) |
| The encoded snapshot is of another version | A compile error from the version assertion, or `InvalidArgument` at load | Use the matching versions (SLM-2) |
| A generated struct does not match the layout that the load reflects | `InvalidArgument` at the dispatch or the draw, with a message such as "the parameter `particles` of the kernel `advance` has elements of the structure `Particle` with the field `position` of the Slang type `float3`, and the bound buffer has elements of the Rust struct `Particle` with that field of the Slang type `int3`" (SLM-26) | Bind a buffer of the struct that the macro generated for that shader. Otherwise report it, because it means that SLMA-7, the device macros of Section 7.1, or the versions do not hold |
| A shader or a module that it imports includes a file with `#include` or `__include`, and the program compiles for the backend `rhi` | One `compile_error!` for each included file, which names the module and the file (SLM-24) | Make the included file a module and `import` it, or build `slango` with the feature `wgpu` |
| A program on the backend `wgpu` names a ray tracing item, the method of a kernel that uses an acceleration structure, or an indirect method | `E0432` or `E0599` from rustc, which does not name the cause (Section 3.11) | Build `slango` with the feature `rhi` instead of `wgpu` |
| A buffer of a generated struct on a CUDA device, where the structure has another layout | `InvalidArgument` at the dispatch or the trace (Section 14.6) | Change the structure as Section 14.6 states |
| The device rejects a kernel with a parameter of an acceleration structure | `Unsupported` from the method of the kernel (SLM-29). On CUDA, a kernel that calls `TraceRayInline` directly fails the whole load instead, with `Compile` from `Shader::load` (Section 3.11) | Use a device with ray queries, or trace through the ray tracing pipeline. After `Compile`, first move the kernel to a file of its own |
| A CUDA or CPU device rejects a kernel with a byte-address buffer that it does not use | `Unsupported` from the method of the kernel (SLM-29) | Move the buffer to a file that the kernel does not import |
| The bindings do not support a ray tracing entry point or a global parameter, or a name conflicts with a ray tracing item | A compile error at the path literal that names it (SLM-28, Sections 7.4 and 7.5) | Change the shader, or load it with `Device::load_module` where that accepts the file (Section 14.7) |
| A kernel of the file uses an `extern` type or constant without a default | A compile error at the path literal with Slang's E45001 (Section 7.11) | Give the declaration a default |
| The program's dependencies give `slango` both backend features | The compile error of SLO-29 of `docs/design/slango.md` | Ask every crate of the graph for the same backend |

### 14.4. Logs

Neither crate emits logs (SLM-4).

### 14.5. Costs

Section 3.10 states the build-time costs of the macro: each call runs on every compilation of the crate that contains it, a release build compiles the runtime dependencies twice, and the first trybuild run is slow. With the feature `vendored`, some commands run the build scripts that build Slang once for the host and once for the target. The second run uses the clone and the libraries that the first left in the shared folder, so Slang is built once for each target directory, except in the known limits of Section 8 of `docs/design/slang-src.md`.

### 14.6. Known Limits

These are properties of the design, recorded and not guarded against:

- An abort inside Slang during an expansion kills rustc (Section 3.7).
- The embedded SPIR-V depends on the Slang of the build machine (Section 3.6).
- A release build compiles `slango`, `wgpu`, and `naga` twice (Section 3.10).
- A new file that changes how an `import` resolves does not trigger a rebuild (Section 3.4).
- A documentation build of a crate that calls the macro needs Slang, and docs.rs, which has none, is not supported (Section 3.8).
- The feature `vendored` of `slango` does not reach the macro's copy of Slang, so a program without a Vulkan SDK at build time enables it on `slango-macros` as well (Section 4.3).
- On the backend `rhi`, the program embeds the text of the shader and of every module that it imports, with their absolute paths on the build machine (SLM-24).
- The backend `rhi` accepts no shader that includes a file with `#include` or `__include`. A file that a shader both includes and imports is not reported, and Slang reads the included text at its path of the build machine when the module loads (SLM-24).
- The structs of two calls of the macro are distinct types, even for one Slang structure that two files import. A `Buffer` of one therefore does not fit the arguments of the other, which rustc reports as `E0308`. Keep the kernels that share a buffer of a structure in one Slang file.
- Each expansion compiles the module twice, once more for the packed layouts of SLM-26, and the second compile does not define `__VULKAN__`, `__D3D12__`, or another macro that a device defines (Section 7.1).
- With the backend `rhi`, a program can depend on `slango-codegen` only as a build dependency or through `slango-macros` (Section 4.3).
- A buffer of scalars or arrays binds to a structure by its stride alone (SLMQ-5).
- The ray tracing items, the methods of SLM-40, and the indirect methods of each kernel struct exist on the backend `rhi` only, and rustc's message for a missing one does not say so (Sections 7.8, 7.11, and 7.12).
- A payload size or a recursion that is too small, and hit groups in another order than the offsets of the instances, are not detected (SLM-32).
- The macro refuses a file with a ray generation entry point that also holds a global buffer of the shader record or a global push-constant buffer, even when no ray tracing entry point uses the buffer and although the load on CUDA accepts the file (SLM-28).
- On a CUDA device, a structure can have another layout than the generated struct, which has the scalar layout (Section 3.13 of `docs/design/slango.md`). A buffer of such a struct fails to bind there with `InvalidArgument`, so no wrong data is read. The user declares the components as separate scalars, or places each vector of two 32-bit components at a multiple of 8 bytes and each of four at a multiple of 16, and keeps the size of the structure a multiple of the largest of these.

The last limit concerns every program that binds a buffer of a generated struct on a CUDA device, with or without ray tracing. The section `# Limits` of the crate documentation of `slango-macros` MUST state it with both remedies, because the error at the call does not give them.

These are not determined: the macro in rust-analyzer and in a cross build that links, and the rpath alone on macOS without `DYLD_LIBRARY_PATH` (SLMA-5).

cargo-semver-checks treats the hidden module `__private` of `slango` as outside the public API. It checks `slango-macros`, but not the grammar of the input of `shader!` or the shape of the generated code (Section 9.3 of `docs/design/tooling.md`). The section "Versions" of the crate documentation of `slango-macros` MUST therefore state what a user can rely on: a later minor version keeps the names, signatures, and fields of the generated items for the same shader, except under the exception to ARCH-41 of `docs/design/architecture.md`. It may add methods, trait implementations, items, and fields of `ShaderHitGroup` and `RayTracingPipelineOptions`. The section also lists the reserved names of SLM-19.

### 14.7. Migration

The crate documentation of `slango-macros` MUST state what changes for a program that already calls the macro, in one section for each release that it compares with, so that a user whose program stops compiling finds the cause.

The section "Changes from 1.0.0" does not name the version that carries its changes, because the release procedure chooses it (TOOL-37 of `docs/design/tooling.md`). It covers these changes:

- The generated structs have the new methods of Sections 7.11 and 7.12, and `Shader` has the new method `ray_tracing_pipeline_with` of M23 (SLM-60). An inherent method that a program defines under one of these names on the same struct is a duplicate definition, so the program no longer compiles.
- The error for a kernel that uses two parameters with one path names the kernel and the path (Section 5.2). In most cases, the release `1.0.0` reported two items that become one Rust name instead. No program that compiled is affected.
- The generator refuses a buffer that a generated struct cannot hold (Section 7.5). The release `1.0.0` generated code that named a missing field, so rustc failed inside that code. A file that compiled with the feature `wgpu` of `slango` still does, through the exception of that section.
- On the backend `wgpu`, a file whose only unsupported parameters fall under the exception of Section 7.5 now compiles. The release `1.0.0` refused it.
- The generator now accepts a uniform structure with a direct member that is an acceleration structure or a byte-address buffer when the kernel does not use that member. The release `1.0.0` refused it.
- A `DescriptorHandle` has a handle type of `slango`, where the release `1.0.0` took it for a `uint2`. A program that uses the generated items of a file with handles can therefore stop compiling. SLM-50 to SLM-52 and SLM-54 state the new items and the refusals.

The section "Changes from 0.2.0-alpha.1" covers what the release `1.0.0` changed:

- Every kernel is a method of `Shader` that returns a `Result`, where it was a public field. Write `shader.saxpy()?` for `shader.saxpy`.
- The names of the generated items follow the words of the Slang name (Section 7.4), so a name with a run of capitals or with underscores changes, such as `csmain` to `cs_main`, and so does the name of a structure that is not in upper camel case.
- A constant buffer or a parameter block of a structure of plain values is one field of the arguments struct instead of one for each member (Section 7.2).
- A shader that includes a file fails to compile for the backend `rhi` (SLM-24).
- A name that is taken or reserved in every module is refused (Section 7.4).
- Every generated struct implements `Default`, and `Eq` and `Hash` where it has no `f32`, so an implementation of one of them by hand now conflicts.
- A file with a kernel that has a parameter of an acceleration structure, which did not compile, now compiles.
- A file with a global `ByteAddressBuffer` or `RWByteAddressBuffer` that no kernel uses, which did not compile, now compiles in the same way when it has no ray generation entry point.
- A file with a ray generation entry point that compiled before can fail now, for three reasons. The walk rejects a ray tracing entry point (SLM-28), a global parameter has a type that the bindings do not support (Section 7.5), or a name conflicts or is reserved (Section 7.4). The conflicting names can be those of the ray tracing items, the global parameters, the structures, and the fields of a structure, even in a file without a kernel. Such a file still loads with `Device::load_module`, except a file with a kernel and a global buffer of the shader record. `load_module` refuses that file on Vulkan and on the backend `wgpu`, while a CUDA device loads it (Section 5.5).
- The first of these reasons covers a file whose kernels use a global push-constant buffer beside a ray generation entry point, which no longer compiles. Move its ray tracing entry points to a file of their own.
- A file with a kernel and a global buffer of the shader record no longer compiles, with or without a ray generation entry point, because the walk of the kernel refuses the buffer. Move its kernels to a file without the buffer.

The section "Changes from 1.0.0" of the crate documentation of `slango-macros` is the one list of what changes after that release for a program whose Slang file has a `DescriptorHandle`. It also names the replacement for a structured buffer that the generator refuses (Section 7.13). The section of the same name in `slango-codegen` cites it.

## 15. References

### 15.1. Normative References

- [RFC2119] Bradner, S., "Key words for use in RFCs to Indicate Requirement Levels", BCP 14, RFC 2119, March 1997, <https://www.rfc-editor.org/info/rfc2119>.
- [RFC8174] Leiba, B., "Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words", BCP 14, RFC 8174, May 2017, <https://www.rfc-editor.org/info/rfc8174>.

## Appendix A. Requirement Summary

This table lists every labelled requirement of this document with a one-line summary.

| Label | Section | Summary |
| --- | --- | --- |
| SLM-1 | 4.2 | The generator lives in the library crate `slango-codegen`, and the macro crate holds only the entry point. |
| SLM-2 | 4.2 | `slango-codegen` requires `slango`, and `slango-macros` requires `slango-codegen`, with exact versions. |
| SLM-3 | 4.2 | Use `syn` 2 and `prettyplease` 0.2, and no `proc-macro-error`. |
| SLM-4 | 4.2 | No unsafe code and no logs in either crate. |
| SLM-5 | 5.1 | The snapshot records each structured buffer's element type, and `bind` rejects a mismatched scalar or vector element, keeps the stride check for a structure that neither holds a descriptor handle nor has the arguments of an indirect command, and binds a generated struct only to a structure. |
| SLM-6 | 5.2 | `slango` provides the hidden, unstable module `__private` for generated code. |
| SLM-7 | 5.3 | The encoding is private, little-endian, and versioned, and a wrong version fails the load. |
| SLM-8 | 5.4 | The hidden trait `StructElement` gives generated structs `BufferElement` and `Element`, and neither `Value` nor `VertexElement`. |
| SLM-9 | 6.1 | One macro, `shader!`, which takes the path of a Slang file as a string literal, alone or after a module declaration with attributes and a visibility. |
| SLM-10 | 6.1 | Paths resolve against the invoking file, with no fallback. |
| SLM-11 | 6.2 | The expansion includes every file that Slang read with `include_str!`, outside the helper macros. |
| SLM-12 | 6.3 | The build script prints only the rpath on Linux and macOS and its rerun instruction for `VULKAN_SDK`. |
| SLM-14 | 6.5 | Every failure is a compile error, at the wrong token of the input or at the literal, never a panic. |
| SLM-15 | 7.1 | `Shader` loads the embedded module with `load_embedded`, holds only the module, and has a method for each kernel. |
| SLM-16 | 7.1 | Each kernel struct dispatches through the public call API with literal paths. |
| SLM-17 | 7.2 | Parameters map to field types by the table of Section 7.2. |
| SLM-18 | 7.3 | Element structs are `#[repr(C)]` with padding, `new`, layout assertions, and `StructElement`. |
| SLM-19 | 7.4 | Names follow fixed rules, and a conflict or a reserved name is a compile error, except for a structure that no generated item needs. |
| SLM-20 | 8 | `slango-codegen` has one `Error` type with four kinds. |
| SLM-21 | 9 | `Shader`, kernel structs, arguments structs that hold a reference, and `ShaderRayTracingPipeline` are neither `Send` nor `Sync`, asserted at compile time. |
| SLM-22 | 10 | A move of the recorded Slang updates the expected text of the compile-fail tests. |
| SLM-23 | 4.3 | Each crate has one Cargo feature, `vendored`, off by default, which only forwards to the crate below. |
| SLM-24 | 7.1 | The generated code embeds the encoded snapshot for the backend `wgpu` and the sources of the shader and its imported modules, in the order of their imports, for the backend `rhi`, which compiles them in a session of their own at load. For that backend, an included file is a compile error. |
| SLM-25 | 7.1 | The hidden macros `wgpu_only!` and `rhi_only!` of `slango` keep the items of the backend of the program's `slango` and drop the others. |
| SLM-26 | 7.1 | Each element struct is emitted in the std430 layout for `wgpu` and in the packed layout for `rhi`, and `bind` checks its stride and the path, offset, and type of each field against reflection. |
| SLM-27 | 5.5 | The interface description holds the ray tracing entry points, their shared global parameters, and acceleration structures. |
| SLM-28 | 5.5 | In a module with a ray generation entry point, every rejection of a ray tracing entry point by the walk is an error at build time, and in any other module none is. A generic ray tracing entry point never causes an error. |
| SLM-29 | 7.7 | Every kernel that Section 7.5 does not leave out is reached through a method of `Shader` that returns `Result`. |
| SLM-30 | 7.8 | The ray tracing items sit at the top level inside `rhi_only!`, only for a module with a ray generation entry point, and the documentation names the feature `rhi`. |
| SLM-31 | 7.8 | Each of the six ray tracing stages has an enumeration of its entry points with `name`, also when the module has none of the stage. |
| SLM-32 | 7.8 | `ShaderHitGroup` and `RayTracingPipelineOptions` state the whole pipeline through `new` and setters, with no assumed size, `Shader::ray_tracing_pipeline` passes each stated field to the builder unchanged, and the documentation of each size and of the order of the groups states what is not checked. |
| SLM-33 | 7.8 | `RayTracingArgs` has a field for every global parameter, used or not, apart from the handles that SLM-50 leaves out. |
| SLM-34 | 7.8 | `ShaderRayTracingPipeline` traces through the public API with literal paths and offers the pipeline of `slango`. |
| SLM-40 | 7.11 | On the backend `rhi`, `Shader::link_modules` loads the embedded sources into a link session, and `Shader::from_module` puts the typed bindings over a linked module. The method of a kernel replaces the link method of the same name. |
| SLM-45 | 7.2 | Every texture parameter is a field `&Texture`, whose documentation states the Slang type and the access. |
| SLM-50 | 7.13 | A `DescriptorHandle` parameter and a buffer of handles map to the handle types of `slango`. Code that does not use the bindless heap gets no field for a handle. |
| SLM-51 | 7.13 | A generated struct can hold a handle and no array of handles, with `FIELDS` that give its Rust type, and then has no layout assertions and no `Default`. |
| SLM-52 | 7.13 | The arguments of a kernel or a ray tracing pipeline that uses the bindless heap have the field `resources` for the table. |
| SLM-53 | 7.13 | The interface description shows handles and the use of the bindless heap, and `ENCODING_VERSION` is 5. |
| SLM-54 | 7.13 | Every generated item that names a handle or a table sits inside `rhi_only!`, and `precompile_file` describes and encodes a kernel with handles, which the backend `wgpu` rejects alone. |
| SLM-55 | 7.12 | Each kernel struct records into a batch and runs indirectly through the public call API with literal paths. The indirect methods take an `IndirectPromise` and sit inside `rhi_only!`. |
| SLM-56 | 7.12 | `ShaderRayTracingPipeline` records a trace into a batch. |
| SLM-60 | 7.8 | `Shader::ray_tracing_pipeline_with` passes the filled builder to a closure before the build, and `ray_tracing_pipeline` calls it with the identity. The generator leaves it out when a kernel has its name. |
