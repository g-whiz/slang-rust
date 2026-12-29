# `slang-compiler` Design

| Field | Value |
| --- | --- |
| Status | Draft |
| Date | 2026-12-29 |
| Applies to | `crates/slang-compiler` and the compile-and-reflect example |

## Abstract

This document specifies `slang-compiler`, the safe Rust crate that wraps the compile and reflection API of the native Slang library, and the compile-and-reflect example that ships with it. It starts from facts about how the recorded Slang behaves with ownership, threads, and failures, and keeps the one list of its known defects. On those facts it defines the ownership model, in which every wrapper holds the object it was created from, and the public API, errors, and threading rules that follow from it.

## 1. Introduction

### 1.1. Problem

Slang exposes its compiler through interfaces in the style of the Component Object Model (COM), whose objects count their own references and refer to each other through raw pointers. A Rust program that uses the raw bindings of `slang-compiler-sys` directly has to do five things:

- It pairs every reference it adds with one release.
- It knows for each function whether the returned pointer carries a reference.
- It keeps each parent object alive for as long as any object created from it is used.
- It reads a diagnostics blob after every call.
- It decides which objects may be used from which threads.

The compiler checks none of this. A mistake is undefined behaviour that often works in a test and fails in a user's program. The one existing third-party Rust binding has an open soundness issue of exactly this kind: objects created from a session crash when they are used after the session is dropped [SLANG-RS-26].

### 1.2. Purpose

`slang-compiler` gives Rust users a safe, idiomatic API for compiling Slang source to target code and for reflecting the parameters and types of compiled programs, with no graphics processing unit (GPU) dependency. It is the layer that `slango` compiles through and that `slango-macros` uses at build time.

This document implements Section 7 and milestone M2 (Section 15.5) of the architecture design. It meets ARCH-14 and the other requirements of that design that apply to this crate, and answers the open questions Q-12 to Q-15 that its Section 17 assigned to this document, and Q-16 for this crate.

It also designs the additive reflection of milestone M9 (Section 15.12 of the architecture design): functions found by name, function modifiers and attributes, generics, specialization with argument types, and the metadata of cooperative types (Sections 6.7 and 9.6), and the two accessors that `slang-rhi` needs (Section 9.7). Every addition is a new item or a new method, so no published item changes.

### 1.3. Audience

The primary readers are the coding agents that extend the crate. The secondary readers are the reviewers who check those changes and the owner of the repository, who approves the decisions.

A reader is expected to know Rust but not Slang, shaders, or COM. Section 2.1 defines the terms that such a reader needs.

### 1.4. Scope

This document covers the facts about Slang that the design relies on, the ownership model, and the public API with its errors, diagnostics, options, reflection types, file system boundary, and raw escape functions. It also covers the `Send` and `Sync` decision for every type, the per-thread rule for nested calls, the crate's stance on defects of Slang, the invariants of the unsafe code, and the Slang surface that is left out. Last, it covers the tests including the fake for Miri, the compile-and-reflect example and its automated check, the needs of continuous integration (CI), and the crate documentation.

### 1.5. Non-Goals

This document does not cover:

- Running compiled code on a GPU, any graphics API, or any type of wgpu, which belong to `slango` (ARCH-14).
- The raw bindings and the build script that links Slang, which `docs/design/slang-compiler-sys.md` specifies.
- An owned snapshot of a program layout that outlives the program it came from, which `slango` keeps as its own private data (Section 7.1 of `docs/design/slango.md`).
- Parsing diagnostics text into structured records, which a later version can add (Section 6.8).
- A version of the API that is `Send` or `Sync`, which `slango` does not need (Section 10).
- The deprecated, experimental, and process-level Slang surface that Section 12 lists.

### 1.6. Defects of Slang and Trusted Input

The crate follows Hard Rule 14 of `AGENTS.md`. It provides a safe interface on the explicit assumption that Slang behaves as its documentation states. With one approved exception, it does not guard against a defect of Slang and is implemented as if the defect did not exist.

The exception is `TypeLayout::find_field_index_by_name`. When a field of the layout has no variable or has the name `$base`, the method MUST compare the names of the fields itself and MUST NOT call Slang, which would end the process (KB-17 and KB-74). It then finds a field that the layout itself declares, by its own name only.

For any other name, it returns `Ok(None)`, except in a structure that inherits. There it MUST fail with the kind `InvalidArgument` for an inherited field, and for a name with a `.` or a `:`, because `None` would say that the structure has no such field. The message points to the field `$base`, in whose layout the inherited fields are. Section 3.1 of `docs/design/slang-rhi.md` records the approval.

A crash that a defect of Slang causes in an edge case is accepted and recorded once in Section 3.12. Shader source, module names, type names, and other text that the crate passes to Slang are trusted input. The crate is sound for well-formed use, and a crash or an abort on pathological input is documented, not prevented.

The checks that a safe interface needs stay whatever Slang's defects are:

- The bounds of every index (SLC-20).
- Null returns.
- The conversion of strings (Section 6.11).
- Objects of another session (SLC-7).
- The reentrant calls that Slang documents as unsupported (SLC-28).

## 2. Requirements Language

Best Current Practice (BCP) 14 defines the key words in this section.

The key words "MUST", "MUST NOT", "REQUIRED", "SHALL", "SHALL NOT", "SHOULD", "SHOULD NOT", "RECOMMENDED", "NOT RECOMMENDED", "MAY", and "OPTIONAL" in this document are to be interpreted as described in BCP 14 [RFC2119] [RFC8174] when, and only when, they appear in all capitals, as shown here.

### 2.1. Terminology

This document uses terms that four other documents define:

- Section 2.2 of `docs/writing-documentation.md` defines terms such as agent, role, user, and public item.
- Section 2.2 of `docs/rust-coding-standards.md` defines terms such as safe crate, interface, vtable, thunk, interface pointer, owning interface pointer, borrowed interface pointer, foreign handle, result code, blob, and diagnostics blob.
- Section 2.1 of `docs/design/architecture.md` defines terms such as component type, compute kernel, CUDA, entry point, global session, session, module, Metal, Metal Shading Language, reflection, shader, shader target, SPIR-V, Vulkan, Vulkan SDK, hot reload, Miri, best effort, build information, recorded commit, recorded Slang, and vendored build.
- Section 2.1 of `docs/design/slang-compiler-sys.md` defines terms such as build tag and opaque handle.

This document calls those four files the writing guide, the coding standard, the architecture design, and the sys design. It adds these terms:

- abort: Stopping the process at once through `std::process::abort`, which runs no destructor of any thread.
- binding: A numbered slot of a target through which a shader reaches one resource, such as a descriptor binding in Vulkan or a register in Direct3D.
- binding range: Slang's name for a run of consecutive bindings of one kind that a type layout uses, such as the bindings of an array of textures.
- binding space: A numbered group of bindings. Vulkan calls it a descriptor set, and Direct3D calls it a register space.
- borrowed return: A pointer that a Slang function returns without adding a reference for the caller, so that the object stays owned by another Slang object.
- capability: A named feature of a target that Slang can require of generated code, such as a version of an instruction set.
- column-major: A matrix layout in which the elements of each column are adjacent in memory.
- compiler option: A setting of Slang that a session, a target, or `link_with_options` passes as an entry of a name and a value, and that Slang collects in the options of the session, of each target, or of a linked program (Section 3.7). The crate represents a list of them as the type `CompilerOptions`.
- composite: A component type that Slang creates by composing several component types into one.
- composition: Combining modules, entry points, and other component types into one composite before linking.
- compute shader: A shader for the compute stage, which runs as a compute kernel.
- constant buffer: A buffer of uniform data that a shader reads, and the type that Slang reflects for such a buffer.
- core module: The Slang module of built-in types and functions that every global session loads when it is created.
- descriptor set: Vulkan's name for a binding space.
- diagnostics: The text of the messages that Slang produced for one call, such as errors, warnings, and notes. The crate represents it as the type `Diagnostics`.
- DirectX Intermediate Language (DXIL): The compiled shader format of Direct3D 12.
- downstream compiler: A separate compiler or library that Slang calls to produce or check some targets, such as glslang for the optimization of SPIR-V, the DirectX Shader Compiler for DXIL, or a C++ compiler for host-callable code.
- foreign exception: An exception that code in another language raises, such as a C++ exception that Slang throws, when it reaches Rust frames.
- front end: The part of Slang that parses, type-checks, specializes, and links Slang code, as opposed to the part that generates code for a target.
- generic parameter: A type parameter of a Slang function or type, which specialization fills in.
- glslang: The reference compiler for GLSL, which Slang loads as part of the shared library `slang-glslang`, together with the tools that optimize and validate SPIR-V.
- High-Level Shading Language (HLSL): The shader language of Direct3D.
- host-callable code: Native code for the central processing unit (CPU) that Slang generates and that the calling process runs directly.
- intermediate representation (IR): Slang's compiled form of a module, which a module can be serialized to and loaded from.
- layout: Slang's description of where each parameter of a program sits in memory and in the bindings of a target, as opposed to its type, because one type can be laid out differently depending on its use.
- layout unit: The unit in which a size or an offset of a layout is counted, which the parameter category determines, such as bytes for uniform data or whole registers for a register category.
- linked program: A component type that `link` returned, which is fully linked and from which target code can be generated. The crate represents it as the type `LinkedProgram`.
- linking: Resolving every dependency of a component type so that code can be generated for it.
- matrix layout: Whether the elements of a matrix are stored row by row, which is row-major, or column by column, which is column-major.
- name pool: The table of a global session that stores each identifier string once.
- OpenGL Shading Language (GLSL): The shader language of OpenGL, which Vulkan tools also accept.
- parameter block: A Slang type that groups shader parameters so that a target binds them as one unit, such as one descriptor set.
- parameter category: The kind of resource that a part of a layout uses, such as uniform bytes, a descriptor slot, or a register, in which its size and offset are counted. Slang calls it `ParameterCategory`.
- platform: A combination of processor architecture and operating system that Rust compiles for, which Rust names by a target triple, such as x86_64 Linux. This document says platform for this sense, so that target always means a shader target.
- preprocessor macro: A name that the Slang preprocessor replaces with a value, as in C, which a session can define for every module it loads.
- profile: A named set of capabilities of a target, such as `spirv_1_5`, which Slang looks up by name.
- quiescent: Said of a set of Slang objects on which no call is running on any thread.
- raw escape function: One of the functions `from_raw`, `into_raw`, and `as_raw` that COM-11 of the coding standard gives every wrapper.
- record layer: A debugging mode of Slang, switched on by an environment variable, in which Slang wraps its objects in recording proxies and writes files.
- reentrant call: A call into Slang that starts on a thread while another call into Slang on the same thread has not returned, such as a call from inside a custom file system.
- register: A numbered binding of Direct3D, such as `t0` for a texture.
- resource: An object that a shader reads or writes through a binding, such as a buffer, a texture, or a sampler.
- resource shape: Slang's classification of a resource, such as a two-dimensional texture or a structured buffer, combined with flags such as whether it is an array.
- row-major: A matrix layout in which the elements of each row are adjacent in memory.
- Rust-implemented COM object: An object that this crate implements in Rust and passes to Slang, which Slang uses through a vtable and counts through `addRef` and `release` like its own objects.
- scalar layout: A memory layout in which each value is aligned only to the size of its scalar elements, which Vulkan allows for buffers through an extension of the same name.
- search path: A directory in which Slang looks for modules that a module imports and for files that it includes.
- semantic: A name with an optional index that marks the meaning of a shader input or output, such as `SV_DispatchThreadID`.
- Slang: The shader language and its compiler, which the native Slang library provides.
- Slang call guard: The crate-private record, kept for each thread, of the calls from this crate into Slang that are in progress on that thread, which makes a reentrant call panic and defers releases until no call is in progress (SLC-28).
- Slang interface: An `interface` declaration in Slang source, which Slang types implement, as opposed to a COM-style interface of the Slang API.
- specialization: Supplying concrete types for the generic parameters of a component type, which produces a new component type.
- stage: The kind of work that an entry point does in a pipeline, such as vertex, fragment, or compute. Slang calls it `SlangStage`.
- standard module: A Slang module that ships next to the Slang library, such as `slang/neural`, and that a module imports by name.
- syntax tree: Slang's in-memory form of parsed source, whose nodes include the types and declarations that reflection returns.
- syntax tree builder: The Slang object that allocates and owns the nodes of syntax trees. A global session, each session, and each module have one.
- target: A shader target that a session compiles for, together with its profile and options.
- target index: The position of a target in the list of targets of a session, which selects the target for code generation and layout. The crate represents it as the type `TargetIndex`.
- thread group: The threads of a compute shader that run together and can share memory. The attribute `numthreads` sets its size.
- type conformance: A component type that records that a concrete type implements a Slang interface, so that dynamic dispatch over that interface can reach the type.
- type layout: The layout of one type for one use, with its size in each parameter category and the layouts of its fields. Slang calls it `TypeLayoutReflection`.
- uniform data: Shader parameters of ordinary types, such as numbers, vectors, and structures of them, which a target places in buffer memory rather than reaching through their own bindings.
- unwinding: Leaving the frames of a call stack one by one after a panic or an exception, and running the destructors of each frame. An unwinding ABI, which is `"C-unwind"` or `"system-unwind"` in Rust, permits a foreign exception to unwind through a call into foreign code.
- user attribute: An attribute with a user-defined name that Slang source attaches to a declaration, such as `[MyHint(3)]`, and that reflection can read.
- variable layout: The layout of one variable, with its offset in each parameter category and the type layout of its type. Slang calls it `VariableLayoutReflection`.
- WebGPU Shading Language (WGSL): The shader language of WebGPU.
- wrapper: A public type of this crate that holds an owning interface pointer, such as `Session` or `Module`.

## 3. Facts About Slang

This section is non-normative. It states each fact about Slang that a later section relies on, once, and says how it is known. Later sections cite these facts by section number.

### 3.1. Sources and Evidence

Every fact concerns the recorded Slang, whose build tag is `2026.23.1` and whose commit is `2cce5d213fa58ffe76336bd99a29a209e4ad1843`, as shipped in the Vulkan SDK 1.4.370.0.

Unless a citation says otherwise, its line numbers are those of the commit `c7954ebd1f1984ad2bfde15f76248db41dc34aa3`, at which most of the facts were read. The recorded Slang keeps some of the implementation files in subdirectories of `source/slang/`.

Each fact carries one of these marks:

- (run): Observed by calling the raw bindings, or the crate's `ffi` tests, against the library of the SDK of the recorded Slang on x86_64 Linux. Reference counts were read by calling `addRef` and then `release`.

  A fact that the `ffi` tests exercise also holds on Windows and macOS, because CI runs them there. CA-2 of Section 15 covers the rest.
- (header `slang.h:N`): Read at line N of `$VULKAN_SDK/include/slang/slang.h`, which holds the same bytes as the header of the source tree (Section 3.2 of the sys design). The header is part of Slang's documented API.
- (documentation `docs/...:N`): Read at line N of a file of Slang's documentation at the recorded commit [SLANG-UG].
- (implementation `source/...:N` or `examples/...:N`): Read at line N of Slang's source tree at the recorded commit. Such a fact is an implementation detail of the recorded commit and not a documented contract. A later recorded Slang can change it without notice.

A statement that none of these establishes is an assumption and appears in Section 15, not here.

### 3.2. The Compile Flow

Slang's own examples and documentation describe one flow (documentation `docs/user-guide/08-compiling.md:680-993`, implementation `examples/hello-world/main.cpp:117-214`). This table lists its steps with the raw call, what the call returns, and how it signals failure.

| Step | Raw call | Returns | Failure signal | Diagnostics parameter |
| --- | --- | --- | --- | --- |
| Create a global session | `slang_createGlobalSession2` (header `slang.h:5994`) | A new reference, count 1 (run) | Negative result code | None |
| Look up a profile or capability | `IGlobalSession::findProfile` (header `slang.h:4118`), `findCapability` | A plain integer | 0 for an unknown name (run) | None |
| Create a session | `IGlobalSession::createSession` (header `slang.h:4110`) | A new reference, count 1, and the global session's count goes from 1 to 2 (run) | Negative result code | None |
| Load a module | `ISession::loadModule` (header `slang.h:4532`), `loadModuleFromSource` (`:4541`), `loadModuleFromIRBlob` (`:4670`), `loadModuleFromSourceString` (`:4693`) | A borrowed return, count 3 on return (run) | Null | Yes, also on success (run) |
| Find an entry point | `IModule::findEntryPointByName` (header `slang.h:5719`), `findAndCheckEntryPoint` (`:5747`) | A new reference | `SLANG_FAIL` with a null output (run) | Only `findAndCheckEntryPoint` |
| Compose | `ISession::createCompositeComponentType` (header `slang.h:4576`) | A new reference | Negative result code | Yes |
| Specialize | `IComponentType::specialize` (header `slang.h:5544`) | A new reference | Negative result code | Yes |
| Rename an entry point | `IComponentType::renameEntryPoint` (header `slang.h:5750`, at the recorded commit) | A new reference (run) | None, because it always returns `SLANG_OK` (implementation `source/slang/slang-linkable.cpp:522-529`, at the recorded commit) | None |
| Link | `IComponentType::link` (header `slang.h:5569`), `linkWithOptions` (`:5600`) | A new reference, which can be the input object itself (run) | Negative result code | Declared, and written only when an exception is caught (implementation `source/slang/slang-linkable.cpp:474-501`) |
| Generate code | `IComponentType::getEntryPointCode` (header `slang.h:5509`), `getTargetCode` (`:5612`) | A new blob reference | Negative result code | Yes, also on success (run) |
| Reflect | `IComponentType::getLayout` (header `slang.h:5481`) | A pointer that is not counted | Null | Yes, but null for an invalid target index (run) |

A compute shader compiled to SPIR-V, WebGPU Shading Language (WGSL), High-Level Shading Language (HLSL), and Metal source in one session went through every step with every diagnostics blob null. The four targets came from one linked program with target indexes 0 to 3 (run).

Creating a global session loads the core module, which is slow. The documentation advises "applications are advised to use a single global session if possible" (documentation `docs/user-guide/08-compiling.md:714`). A reload of a small module in a new session of a kept global session costs less than a tenth of a reload with a new global session (Section 3.9 of `docs/design/slango.md`).

The default descriptor of a global session has `structureSize` 80, `apiVersion` 0, and `minLanguageVersion` 2025 (Section 3.11 of the sys design). The strings and arrays of `SessionDesc` are copied during `createSession`, so the caller may free them after the call returns (implementation `source/slang/slang-global-session.cpp:832-857`).

The field `SessionDesc::allowGLSLSyntax` is read nowhere in the implementation. GLSL input needs the field `enableGLSL` of the global session's descriptor together with the compiler option `AllowGLSL` (implementation, by a search of `source/`).

The header states that "Entry point code requires a component type that is fully specialized and fully linked" (header `slang.h:5490-5491`). `getEntryPointCode` on an entry point that was not linked returned `SLANG_FAIL` with the text of an internal assertion (run).

`createCompositeComponentType` with one input returns that input with one more reference (implementation `source/slang/slang-session.cpp:448-459`). Its header comment says that it returns null on failure (header `slang.h:4570-4571`), but it returns a result code.

`specialize` can set its output even when it fails (implementation `source/slang/slang-linkable.cpp:446-448`). `link` and `linkWithOptions` on a composite that needs nothing more linked return the input object itself (run).

`renameEntryPoint` takes a component type with one entry point (header `slang.h:5744-5748`, at the recorded commit). It does not check that count, and the renamed component type gives its one new name for every entry point, behind an assertion that the position is 0 (implementation `source/slang/slang-linkable-impls.h:295-300`, at the recorded commit). It copies the name.

The new name is the name override of the entry point in reflection, while its name there and `findEntryPointByName` keep the source name. The SPIR-V of `getEntryPointCode` holds it when the option `VulkanUseEntryPointName` is on. An empty name leaves the source name in both. A specialization of a renamed component type keeps the new name. Two renamed copies of the same specialization in one program give one entry point in the SPIR-V of `getTargetCode`, under the second name, while `getEntryPointCode` returns each under its own name (run).

The number of entry points of a component type follows from how it was made:

- A module has none (implementation `source/slang/slang-module.h:358`).
- An entry point has one (`source/slang/slang-entry-point.h:283`).
- A type conformance has none (`source/slang/slang-linkable-impls.h:502`).
- A composite has the entry points of its children, in order (`source/slang/slang-linkable-impls.cpp:60-66`, `:113-116`).
- A specialized component type has those of its base (`source/slang/slang-linkable-impls.h:132`).
- A renamed component type has those of its base (`source/slang/slang-linkable-impls.h:286`, at the recorded commit).
- A linked program has the entry points of its input, because linking adds only the requirements of modules (`source/slang/slang-check-shader.cpp:2943-2975`).

Section 6.7 relies on these rules, because the alternative, reading the count from the layout, can let an exception escape (Section 3.12, KB-1).

`loadModuleFromSourceString` uses its path argument for diagnostics and to resolve relative `#include` and `import`, and when a real file exists at that path, Slang canonicalizes the path through the operating system (implementation `source/slang/slang-session.cpp:326-333`).

Slang's examples print the diagnostics blob after every call when it is not null, whether or not the call failed, and only then test the result (implementation `examples/example-base/example-base.h:125-131`). The user guide gives the reason: diagnostics include "warnings and other helpful messages that may be produced even for successful compiles" (documentation `docs/user-guide/08-compiling.md:872`).

### 3.3. What Holds What

A session holds a counted reference to its global session (implementation `source/slang/slang-session.h:453`, set at `source/slang/slang-session.cpp:63-65`). The count of the global session went from 1 to 2 on `createSession` and back to 1 when the session was released (run).

The documentation states that "the global session should be freed after any objects created from it" (documentation `docs/user-guide/08-compiling.md:724`). The global session owns the name pool that holds every identifier string (implementation `source/slang/slang-global-session.h:235`).

A session holds every module it loaded, in three containers (implementation `source/slang/slang-session.h:251-257`), which is why a loaded module has count 3 when the loader returns it (run). The header documents that "Code loaded and compiled within a session is owned by the session and will remain resident in memory until the session is released" (header `slang.h:4516-4517`). A session also holds counted references to its file system (implementation `source/slang/slang-session.h:280-285`).

A component type, which includes modules, entry points, composites, specialized component types, and linked programs, holds its session only as a raw pointer, `Linkage* m_linkage` (implementation `source/slang/slang-linkable.h:416`, set at `source/slang/slang-linkable.cpp:81-84`). The count of the session stayed 1 through a module load, a composition, and a link (run).

A composite holds counted references to its children (implementation `source/slang/slang-linkable-impls.h:75`), and composing raised the count of the module from 3 to 4 and of the entry point from 2 to 3 (run). A specialized or renamed component type holds its base (implementation `source/slang/slang-linkable-impls.h:180`, `:314`).

A module holds its entry points, so `findEntryPointByName` returns an entry point with count 2 (run). `findAndCheckEntryPoint` and `getDefinedEntryPoint` also return a new reference, which they hand over with `detach` exactly as `findEntryPointByName` does (implementation `source/slang/slang-module.h:143-196`).

A component type holds one target program for each target, which holds the program layout and the compiled artifacts (implementation `source/slang/slang-linkable.h:423`). Calling `getLayout` twice returns the same pointer (run). The documentation states that "the lifetime of a `ProgramLayout` is tied to the `IComponentType` that returned it" (documentation `docs/user-guide/08-compiling.md:944-946`).

The header states that "It is the responsibility of the caller of any method that returns a ISlangBlob to release the blob" (header `slang.h:1653-1655`). A diagnostics blob has count 1 when it is returned (run).

A code blob has count 2, because the artifact cache of the component type holds another reference (run). The sub-interfaces that `castAs` returns from a metadata object are not counted and are owned by that metadata object (header `slang.h:4826-4830`).

Blobs and metadata objects do not depend on their session. The diagnostics and code blobs are self-contained objects, such as `StringBlob`, `ListBlob`, `RawBlob`, and `ScopeBlob`, which holds its scope through a counted pointer (implementation `source/core/slang-blob.h`). A metadata object is an `ArtifactPostEmitMetadata`, which answers from its own lists and never reads the session (implementation `source/compiler-core/slang-artifact-associated-impl.h:222-300`, `source/compiler-core/slang-artifact-associated-impl.cpp:337-359`).

The `ffi` test `blobs_and_metadata_stay_valid_after_every_other_object_is_released` takes a code blob and a metadata object out through `into_raw` and releases every other object. The allocator overwrites freed blocks on Linux with the GNU C library. The bytes of the blob still equal a copy taken before, and the metadata still answers a query (run).

The reflection objects are opaque handles that are not counted (Section 3.4 of the sys design). Section 3.9 states what they point into.

`IGlobalSession::getBuildTagString` and `spGetBuildTagString` return a static string (implementation `source/slang/slang.cpp:57-75`). `spGetBuildTagString` takes no argument, and the header documents that it returns "exactly the same result as the method getBuildTagString on IGlobalSession" and "does not require the creation of a session" (header `slang.h:2080-2092`).

The strings of a module have three owners, and each can be null:

- `IModule::getName` returns a string of the name pool of the global session (implementation `source/slang/slang-module.cpp:89`, `:291-296`, `source/slang/slang-session.cpp:71`, `source/slang/slang-global-session.h:235`).
- `getFilePath` returns a string that the module holds (implementation `source/slang/slang-module.cpp:298-303`).
- `getDependencyFilePath` returns a string of a source file that the session's source manager holds (`:317-323`).

### 3.4. Lifetime Hazards

A module that holds its own reference, used after its session was released, still answered `getName` and `findEntryPointByName`, and then `getLayout` crashed the process with a segmentation fault (run). A linked program that holds its own reference, used through `getEntryPointCode` after its session was released, crashed the same way (run).

The cause is that every code path of a component type starts from its raw session pointer and reads the session's list of targets (implementation `source/slang/slang-linkable.cpp:122-125`, `:247-250`). This is the defect of [SLANG-RS-26].

Releasing the global session before its session, then compiling, reflecting, and releasing everything else, did not crash, also with the allocator set to overwrite freed memory (run). The implementation shows a write to freed memory on that path all the same, whenever the session holds the last reference to its global session.

The session holds that reference in its member `m_retainedSession` (implementation `source/slang/slang-session.h:453`, set at `source/slang/slang-session.cpp:63-65`). Its syntax tree builder is the member `m_astBuilder`, declared earlier (implementation `source/slang/slang-session.h:234`).

C++ destroys members in reverse order of declaration, after the body of the destructor, which is not involved (implementation `source/slang/slang-session.cpp:129-144`). So the destruction of a session runs these steps:

1. The session releases the global session, which frees it when that was the last reference.
2. The destructor of the session's builder calls `incrementEpoch`, which increments the member `m_epochId` of the freed global session (implementation `source/slang/slang-ast-builder.cpp:235-243`, `:443-446`, `source/slang/slang-global-session.h:216`).
3. The session's builder holds the root builder of the global session as its parent (implementation `source/slang/slang-global-session.cpp:815`, `source/slang/slang-ast-builder.h:931`, set at `source/slang/slang-ast-builder.cpp:210-221`). When it releases the last reference to the root builder, the destructor of the root builder writes into the freed global session a second time.

Slang's own reference therefore does not make the release safe. Another reference has to keep the global session alive until the session is destroyed.

These are implementation details of the recorded commit (Section 3.1), and Section 5.2 and SLC-4 rely on them.

Slang issue 6344 reported a crash on this path and was closed by documenting the release order [SLANG-6344]. Issue 6480 asks that a global session can be released before its sessions [SLANG-6480].

A module name can be loaded once per session. A second load of the same name with different source returns null with the diagnostic `error[E38202]: module already loaded with different source`, and a second load with identical source returns the same pointer (run). Modules stay loaded until the session is released (header `slang.h:4516-4517`).

A load by name that finds no file for the module fails in a way that the session remembers:

1. After every candidate file name of Section 3.8 fails, Slang reports the diagnostic `E00001`, `cannot open file`, with the name of a candidate source file (implementation `source/slang/slang-session.cpp:1842-1843`, `source/slang/slang-diagnostics.lua:137`).
2. It then returns null and stores a null entry for the module name (`source/slang/slang-session.cpp:1845-1852`).
3. Every later load of that name in the same session returns null with no diagnostics. This holds for a load by name (`:1543-1550`) and for a load from source or IR under that name (`:294-297`).

Adding the missing file does not help, so the recovery is a new session, which loads it (run). A load that fails to compile stores no such entry, because Slang removes the name again (`:1138-1147`, `:1158-1164`).

`loadModuleFromIRBlob` with bytes that are not a serialized module returns null with no diagnostics (run). That is the same signal as a load after a failed search, so the crate cannot tell the two causes apart (Section 6.5).

After `slang_shutdown` (header `slang.h:6018-6023`), a new global session is created with `SLANG_OK`, but its first module load fails with the diagnostic `unexpected: unknown stage atom` (run).

### 3.5. Threading

The header states: "A single global session object is currently *not* thread-safe. Unless documented otherwise, a global session and the objects created from it should be externally synchronized when shared across threads."

It adds: "Distinct global sessions may be used from different threads in parallel." (header `slang.h:4098-4101`).

The documentation names the functions that create a global session and `spGetBuildTagString` as thread-safe (documentation `docs/user-guide/08-compiling.md:997-1007`), on the condition that "Slang has been built with the C++ multithreaded runtime, as is the default" (`:1009`). It also states that "Front-end operations such as loading modules, type checking, specialization, and `link()` are not reentrant and require external synchronization when multiple threads share a global session, a session, or objects created from them." (`:1011`).

Five methods of a fully specialized and linked component type, which are `getEntryPointCode`, `getResultAsFileSystem`, `getTargetCode`, `getTargetMetadata`, and `getEntryPointMetadata`, are documented as supported for concurrent code generation. The documentation adds that "it should not yet be treated as fully hardened for every production workload" (header `slang.h:5497-5507`, documentation `docs/user-guide/08-compiling.md:1015-1030`).

On reference counts, the documentation states: "Unless documented otherwise, do not assume that an arbitrary Slang API object can be retained or released safely from unrelated threads solely because it is exposed as a COM interface." (documentation `docs/user-guide/08-compiling.md:1034`).

In the implementation, the global session, the session, and every component type count their references atomically (implementation `source/core/slang-smart-pointer.h:21`, `:38`, `:49-60`, `source/slang/slang-global-session.h:109-121`, `source/slang/slang-session.h:91-103`, `source/slang/slang-linkable.h:98-108`), and so do blobs and file systems (implementation `source/core/slang-com-object.h:38-52`, `:67-76`). Some objects are not counted at all, such as static blobs and the operating system's file system (implementation `source/core/slang-blob.h:381`, `source/core/slang-file-system.h:88-89`).

The session takes a recursive mutex around composition, specialization, linking, and layout creation (implementation `source/slang/slang-session.h:246`), but module loading, the loaded-module containers, the name pool, and several reflection caches are not guarded (implementation `source/slang/slang-session.cpp:199-238`, `:734-770`).

Slang keeps state per thread. The pointer to the current syntax tree builder is a thread-local variable (implementation `source/slang/slang-ast-builder.cpp:1714`).

A global session sets it on the thread that creates it (implementation `source/slang/slang-global-session.cpp:70`) and clears it on destruction only if that thread's value is its own (`:149-150`). The last internal error message is thread-local as well (implementation `source/core/slang-signal.cpp:18`).

Creating a global session on one thread, using it on a second thread, and releasing everything on the first thread did not crash, also with freed memory overwritten (run). Using an earlier global session after a later one on the same thread was destroyed did not crash (run). Each is one execution and proves nothing about other executions.

The current syntax tree builder of a thread is that of the global session created last on it (implementation `source/slang/slang-global-session.cpp:70`, `:149-150`). A front-end call saves the current builder, sets its session's builder, and restores the saved pointer when it returns (implementation `source/slang/slang-ast-builder.h:991-1000`). The reflection functions resolve types through the current builder without setting it (implementation `source/slang/slang-reflection-api.cpp:658-683`, `source/slang/slang-ast-val.cpp:72-94`).

Slang's documentation states no limit on the number of global sessions on one thread. Two global sessions on one thread, each with a session, can be dropped in either order without a fault (run).

A front-end call is not reentrant in the implementation either. A load in progress reads and writes the session's table of loaded modules (implementation `source/slang/slang-session.cpp:1543-1563`, `:1845-1852`), so a second load on the same session that starts from inside the first, such as from a custom file system, changes the table under the first.

### 3.6. Failure Signals and Diagnostics

Slang signals failure through four channels, and each call uses a different mix of them.

The first is the result code. `SlangResult` is an `int32_t` in which "negative values indicate failure results, while zero or positive results indicate success" (header `slang.h:1366-1367`).

The header warns "Never use result != SLANG_OK to test for failure, as there may be successful codes != SLANG_OK." (`:1406-1407`).

Most failures return `SLANG_FAIL`, an invalid target index returns `SLANG_E_INVALID_ARG`, and a missing back end returns `SLANG_E_NOT_FOUND` (run). `getEntryPointMetadata` returns `SLANG_E_NOT_AVAILABLE` in two cases: when code generation failed, with diagnostics, and when the generated code has no metadata (implementation `source/slang/slang-linkable.cpp:342-350`).

The second is a null return. The module loaders, `getLayout`, `getLoadedModule`, `specializeType`, `getTypeLayout`, `getContainerType`, `slang_createBlob`, and most reflection lookups report failure or absence only by returning null (run for the loaders and `getLayout`, header for the others).

The third is the diagnostics blob. Slang leaves it null when there is no message (implementation `source/compiler-core/slang-diagnostic-sink.cpp:584-588`). Otherwise it holds the rendered text of every message of the call, in UTF-8, and "Diagnostic blobs produced by the Slang compiler are always null-terminated" (documentation `docs/user-guide/08-compiling.md:885`), which a run confirmed.

A module load with two warnings returned a non-null module and a diagnostics blob (run). A load with an undefined identifier returned null and a blob whose first line starts with `error[E30015]` (run). There is no structured list of messages, and the options `EnableRichDiagnostics`, `EnableMachineReadableDiagnostics`, and `DiagnosticColor` change the format of the text.

A successful call can carry error wording. With only the main Slang library on the loader path, `getEntryPointCode` for SPIR-V returned `SLANG_OK` and usable SPIR-V, together with a diagnostics blob that starts `error[E00100]: failed to load downstream compiler 'spirv-opt'` (run).

Slang reports a failed load of a downstream compiler once and caches the failure for the global session (implementation `source/slang/slang-check.cpp:91-178`). So the message appears only in the diagnostics of the first generation of SPIR-V in each global session, and later generations succeed with no diagnostics (run, Section 3.11).

The fourth is the internal error message that `slang_getLastInternalErrorMessage` returns (header `slang.h:6078`). It is set when Slang raises an internal error and never cleared, so it is stale after later successful calls (run). The same text also appears in the diagnostics blob of the failing call (run).

This table lists the channels that each call that the crate makes uses.

| Call | Result code | Null return | Diagnostics |
| --- | --- | --- | --- |
| `slang_createGlobalSession2`, `createSession` | Yes | Output stays null | None |
| `findProfile`, `findCapability` | None | Returns 0 | None |
| The four module loaders | None | Yes | Yes, also on success |
| `findEntryPointByName` | `SLANG_FAIL` | Output null | No parameter |
| `findAndCheckEntryPoint` | Yes | Output null | Yes |
| `getDefinedEntryPoint` | Yes | None | No parameter |
| `createCompositeComponentType`, `specialize` | Yes | None | Yes |
| `link`, `linkWithOptions` | Yes | None | Only when an exception is caught |
| `renameEntryPoint` | Always `SLANG_OK` | None | No parameter |
| `getEntryPointCode`, `getTargetCode` | Yes | None | Yes, also on success |
| `getLayout` | None | Yes | Yes, but none for an invalid target index |
| `getTargetMetadata`, `getEntryPointMetadata` | Yes | None | Yes |
| `createTypeConformanceComponentType` | `SLANG_OK` or `SLANG_FAIL`, and every exception is caught (implementation `source/slang/slang-session.cpp:911-913`). A type that does not implement the interface returned `SLANG_FAIL` with no diagnostics (run) | None | Yes |
| `IMetadata::isParameterLocationUsed` | Yes | None | No parameter |
| `spReflection*` | Mostly none | Null or 0 | No parameter |

These functions index an array without checking the index. The first nine are in the subset of Section 9.3. The function in the second column returns the count that bounds the index, and the third column gives the implementation, at the lines of `source/slang/slang-reflection-api.cpp` unless the column names another file.

| Function | Bounded by | Implementation |
| --- | --- | --- |
| `spReflection_GetParameterByIndex` | `spReflection_GetParameterCount` | `:5419` |
| `spReflection_getEntryPointByIndex` | `spReflection_getEntryPointCount` | `:5491` |
| `spReflectionEntryPoint_getParameterByIndex` | `spReflectionEntryPoint_getParameterCount` | `:5183`, `:290` |
| `spReflectionTypeLayout_GetFieldByIndex` | `spReflectionTypeLayout_GetFieldCount` | `:1442` |
| `spReflectionTypeLayout_GetCategoryByIndex` | `spReflectionTypeLayout_GetCategoryCount` | `:1684`, with the count at `:1674` |
| `spReflectionType_GetFieldByIndex` | `spReflectionType_GetFieldCount` | `:600` |
| `spReflectionFunction_GetParameter` | `spReflectionFunction_GetParameterCount` | `:4619` |
| `spReflectionUserAttribute_GetArgumentType` | `spReflectionUserAttribute_GetArgumentCount` | `:351` |
| `spReflectionTypeLayout_getFieldBindingRangeOffset` | `spReflectionTypeLayout_GetFieldCount` | `:3105-3117` |
| `spReflection_GetTypeParameterByIndex` | `spReflection_GetTypeParameterCount` | `:5449` |
| `spReflection_getHashedString` | `spReflection_getHashedStringCount` | `:5681` |
| `IModule::getDependencyFilePath` | `IModule::getDependencyFileCount` | `source/slang/slang-module.cpp:317-319` |

The binding-range and descriptor-set functions of Section 9.3 that take an index, other than `getFieldBindingRangeOffset`, check it (implementation `source/slang/slang-reflection-api.cpp:2689-2693`, `:2940-2944`). `spReflectionDecl_getName` dereferences its argument without a null check (`:4768-4770`).

`getEntryPointCode` with a target index past the end returned `SLANG_E_INVALID_ARG` with no blob (run). With an entry point index of -1 it returned `SLANG_FAIL` with no blob (run). The crate checks the entry point index itself (Section 6.7), because a safe interface checks the bounds of every index.

Methods of the interfaces are declared `SLANG_NO_THROW`, and Slang raises internal errors and fatal diagnostics as C++ exceptions (implementation `source/core/slang-signal.cpp:169-172`, `source/compiler-core/slang-diagnostic-sink.cpp:696-700`). The module loaders, `link`, and `createTypeConformanceComponentType` catch every exception (implementation `source/slang/slang-session.cpp:214-235`, `:260`, `:911-913`, `source/slang/slang-linkable.cpp:474-501`). `getLayout`, the outer frame of `getEntryPointCode`, `specialize`, `findAndCheckEntryPoint`, and the reflection functions have no `try` (implementation `source/slang/slang-linkable.cpp:119-132`, `:241-265`, `:392-450`, `source/slang/slang-module.cpp:104-140`).

KB-1, KB-2, and KB-29 of Section 3.12 list the inputs for which an exception escapes. Apart from the input of KB-29, `specialize` with wrong, missing, or deeply nested type arguments returned errors without an exception (run). So did code generation and metadata of a program specialized with a type nested 300 levels deep (run).

`findAndCheckEntryPoint` with a name that the module does not define returned `SLANG_FAIL` with the diagnostics `E38000` and `E30015` (run). A function without a `[shader]` attribute but with `[numthreads]` is found by `findEntryPointByName` too, and `findAndCheckEntryPoint` with the vertex stage on such a compute kernel returned success (run).

### 3.7. Compiler Options

A compiler option is a `CompilerOptionEntry` of a name and a `CompilerOptionValue` with a kind, `Int` or `String`, two integers, and two strings (header `slang.h:1342-1361`). The header of the recorded Slang has 165 option names, of which the last is `ValidateWithDownstreamCompiler` with the value 165, and the sentinel `CountOf`, which the generated bindings declare as the newtype `CompilerOptionName`. The documentation promises that "existing values are never changed" and that new options get values above `CountOf` (documentation `docs/user-guide/08-compiling.md:1130-1136`).

The documentation lists 54 options with their encodings (`:1070-1126`), including `WarningLevel`, whose "`intValue0` encodes a `SlangWarningLevel`" (`:1081`). The header states the kind of some other options in a comment after the name, such as "bool" for `PreserveParameters` (header `slang.h:1075`) and "intValue0: SlangLanguageVersion" for `LanguageVersion` (`:1165`).

The implementation reads them that way (implementation `source/slang/slang-emit.cpp:1482`, `source/slang/slang-compiler-options.h:448`). Neither source states the value kind of every other option.

Three values below `CountOf` name no option that an option set holds: `REMOVED_SerialIR` (79), which was removed, `CountOfParsableOptions` (111), a "historical sentinel", and `GetCompilerPath` (159), which is "never stored on an option set" and serves only the command-line parser (header `slang.h:1130`, `:1172`, `:1330-1335`).

`WarningsAsErrors` and `EnableWarning` take a comma-separated list of diagnostic names or numbers, and `WarningsAsErrors` also takes the single value `all`. `DisableWarning` takes one diagnostic name or number (implementation `source/slang/slang-compiler-options.cpp:618-660`, `source/slang/slang-diagnostics.cpp:59-133`).

Slang reads the three warning options only in `applySettingsToDiagnosticSink` (implementation `source/slang/slang-compiler-options.cpp:613-660`). Its callers pass the options of the session or of a component type, never those of a target (implementation `source/slang/slang-session.cpp:205`, `:250`, `:443`, `:894`, `source/slang/slang-compiler-tu.cpp:112-113`, `source/slang/slang-linkable.cpp:255-256`, `:314`, `:339-340`, `:536-537`, `:576`, `:753-754`, `:774-775`).

A diagnostic name that Slang does not know is reported there, as the diagnostic `UnknownDiagnosticName`. So it appears in the diagnostics of a load, a composition, a link, or a code generation, never at `createSession`, and the call still succeeds (run). A diagnostic number is never rejected (implementation, same lines).

Slang reads `LanguageVersion` only through `getLanguageVersion` (implementation `source/slang/slang-compiler-options.h:442-449`). Every caller reads the options of the session, or those of the front end, which inherit only the options of the session (implementation `source/slang/slang-session.cpp:93`, `:1083`, `source/slang/slang-check-shader.cpp:1791`, `:3854`, `source/slang/slang-compile-request.cpp:60-64`, `:325`).

So the recorded Slang never reads `LanguageVersion` or the three warning options from the options of a target. It reads `UseUpToDateBinaryModule` only from the session's options as well (implementation `source/slang/slang-session.cpp:1324`).

Neither the header nor the user guide states the value kind of `AllowGLSL` or `ValidateUniformity` (header `slang.h:1143-1144`, documentation `docs/user-guide/08-compiling.md:1117`). The command-line parser stores each of them as the integer 1 (implementation `source/slang/slang-options.cpp:2801-2802`, `:2850`).

The recorded Slang reads both with `getBoolOption`, from the first integer of the first entry, as on for any value other than 0 (implementation `source/slang/slang-compiler-options.h:264-272`). It reads `ValidateUniformity` at `source/slang/slang-emit.cpp:1486`, and `AllowGLSL` at `source/slang/slang-parser.cpp:9991`, `:10023`, and `source/slang/slang-check-modifier.cpp:1971` (implementation).

Slang turns an entry of `EmitSpirvDirectly` into the method of generating SPIR-V when it loads the entry. A value other than 0 selects `SLANG_EMIT_SPIRV_DIRECTLY`, and 0 selects `SLANG_EMIT_SPIRV_VIA_GLSL`, the generation through GLSL and glslang. Either replaces an earlier method.

An entry of `EmitSpirvViaGLSL` selects `SLANG_EMIT_SPIRV_VIA_GLSL` only while the method is still the default. `EmitSpirvMethod` (118) is an option of its own, whose entries are appended (implementation `source/slang/slang-compiler-options.cpp:26-41`, header `slang.h:1188`).

Slang generates SPIR-V directly unless the method is `SLANG_EMIT_SPIRV_VIA_GLSL` (implementation `source/slang/slang-compiler-options.h:340-346`), so generation through GLSL is not Slang's default.

The recorded Slang validates the SPIR-V that it generates directly only when the environment variable `SLANG_RUN_SPIRV_VALIDATION` is `1`. The option `SkipSPIRVValidation` turns that validation off even then (implementation `source/slang/slang-emit.cpp:3409-3431`, documentation `docs/user-guide/08-compiling.md:1087`). By default, the recorded Slang therefore does not validate SPIR-V, with or without `slang-glslang`.

Without `slang-glslang`, it does not validate SPIR-V even when the variable is `1`, because it skips validation together with optimization after the failed load of the downstream compiler (implementation `source/slang/slang-emit.cpp:3548-3665`, run on x86_64 Linux).

Slang validates neither the name nor the value kind of an entry. It copies both integers always and both strings only when the kind is `String`, and accepts an unknown name, a wrong kind, or a null string silently (implementation `source/slang/slang-compiler-options.cpp:11-43`). It appends each entry that it loads to the option set.

Slang reads an option that holds one value from the first entry of that option, because `getIntOption` and `getBoolOption` read the first element of the option's array (implementation `source/slang/slang-compiler-options.h:130-138`, `:264-283`). For such an option, a later entry has no effect while an earlier entry of the same option exists. An option that holds several values, such as the three warning options, applies every entry (implementation `source/slang/slang-compiler-options.cpp:613-660`).

Options are accepted in three places: the session descriptor, each target descriptor, and `linkWithOptions` (documentation `docs/user-guide/08-compiling.md:1037-1038`). The session's options are built first from the descriptor's fields, including search paths and preprocessor macros, then from its entries.

Each target inherits the session's options, applies its own fields, and then its own entries override. `defaultMatrixLayoutMode` applies only when no entry sets a matrix layout (implementation `source/slang/slang-session.cpp:177-197`, `source/slang/slang-global-session.cpp:812-881`).

The entries of `linkWithOptions` go into the option set of the component type that the call returns, which code generation applies after the session's (implementation `source/slang/slang-linkable.cpp:504-520`, `:255-256`). That object is the input itself when the input needs nothing more linked (implementation `source/slang/slang-check-shader.cpp:2974`), as for the composite of Section 3.2 (run).

Slang adds the entries to the option set rather than replacing what it holds (implementation `source/slang/slang-compiler-options.cpp:24`), so repeated calls on one object accumulate options in it.

The input can be a module, which the session holds and returns to every later load of the same name (Section 3.4), so the options then stay in the session's module.

Several descriptor fields duplicate options. The target fields `format`, `profile`, `floatingPointMode`, `lineDirectiveMode`, and `forceGLSLScalarBufferLayout` correspond to the options `Target`, `Profile`, `FloatingPointMode`, `LineDirectiveMode`, and `GLSLForceScalarLayout`, and the session fields `searchPaths` and `preprocessorMacros` correspond to `Include` and `MacroDefine` (implementation, same lines). Slang's default matrix layout is row-major (implementation `source/slang/slang-global-session.cpp:859-861`, header `slang.h:4452`).

`Linkage::addTarget`, which `createSession` calls for each target, builds the options of the target in this order (implementation `source/slang/slang-session.cpp:278-311` of the recorded commit):

1. It makes the target inherit the options of the session.
2. It overwrites `FloatingPointMode` from the field `floatingPointMode` of `TargetDesc`, unless the field holds its default.
3. It applies the field `flags`. The bit `SLANG_TARGET_FLAG_GENERATE_SPIRV_DIRECTLY` sets the method of generating SPIR-V to `SLANG_EMIT_SPIRV_DIRECTLY`, and a cleared bit leaves the method unchanged (implementation `source/slang/slang-compiler-options.cpp:506-517`). The default flags, `kDefaultTargetFlags`, are that one bit, which the generated `TargetDesc::default` also holds (header `slang.h:823-826`, `:4400`).
4. It sets the profile from the field `profile`, even when the field is 0.
5. It overwrites `LineDirectiveMode` from the field `lineDirectiveMode`, unless the field holds its default.
6. It turns `GLSLForceScalarLayout` on when the field `forceGLSLScalarBufferLayout` is `true`.
7. It loads the target's own entries and applies them over what the target holds.

So an entry of the target wins over a field, and a target with default fields keeps the floating-point mode, the line directive mode, and the scalar layout of the session's options. Its default flags still overwrite a method of `SLANG_EMIT_SPIRV_VIA_GLSL` that the session's options set.

The entries of `DownstreamArgs` combine across the levels. Slang passes a downstream compiler the arguments of every level, the lowest level first (implementation `source/slang/slang-compiler-options.h:101-104` of the recorded commit).

When it generates code, Slang starts the options of each target program from the options of the component type, which hold the entries of `linkWithOptions`. It then adds the options of the target that those do not set, so an entry of `linkWithOptions` wins over one of the target (implementation `source/slang/slang-target-program.cpp:15-21`). The front end, which parses and checks source, inherits only the options of the session (implementation `source/slang/slang-compile-request.cpp:60-64`).

Section 7.2 records, for each typed option, from which of these options the recorded Slang reads it. Apart from the command-line parser and the inheritance of one component type from its base, these are the only places where one set of options inherits from another (implementation `source/slang/slang-linkable-impls.cpp:358`, `source/slang/slang-options.cpp:4483`).

The options have these effects in the recorded Slang, which the `ffi` tests of Section 13.3 observe on Linux, Windows, and macOS (run):

- An unknown diagnostic name in `warnings_as_errors` does not fail the load. The load succeeds, and its diagnostics hold `error[E31111]: unknown diagnostic` together with the original warning, which is another success with error wording (Section 3.6, SLC-9). A known warning, by its number `41024` or by its name `comma-operator-used-in-expression`, fails the load under `warnings_as_errors`, and `disable_warning` with either form silences it.
- `UseUpToDateBinaryModule` makes Slang compile the source again when a `.slang-module` file is older than its source. Without it, Slang loads the stale binary module. The typed setting wins over a later raw entry of the option, as Section 7.1 states.
- A raw entry of `MatrixLayoutRow` or `MatrixLayoutColumn` in the session's options wins over the field `defaultMatrixLayoutMode`.
- `LineDirectiveMode::None` on the session removes the `#line` directives that the default puts in HLSL, and a target with `LineDirectiveMode::Standard` has them again. `emit_spirv_directly(Toggle::Off)` on the session gives SPIR-V whose generator word is 8, which is glslang, instead of 40, which is Slang, and a target with `Toggle::On` gives 40 again. `GLSLForceScalarLayout` on the session gives an array stride of 12 where the default gives 16, and a target with `Toggle::Off` gives the default output exactly.
- `FloatingPointMode::Precise` adds `NoContraction` decorations to SPIR-V that `FloatingPointMode::Fast` does not, and a target with `Precise` on a session with `Fast` gives the output of `Precise` exactly. The HLSL of the two modes is identical.
- `language_version` 2025 warns about the comma operator with `E41024`, and 2026 fails the same source with `E30019`, because the comma creates a tuple there.
- `Optimization` None and Maximal give different SPIR-V. `DebugInformation` Maximal imports the instruction set `NonSemantic.Shader.DebugInfo.100`, and None imports no non-semantic instruction set. `VulkanUseEntryPointName` names the entry point after its function instead of `main`.
- `ForceDXLayout` and `ForceCLayout` change the `Offset` decorations, and the same option on the session and on a target gives the same output. `PreserveParameters` changes the SPIR-V of the test kernel only in the order of its type declarations, and an unused global `RWStructuredBuffer` is not kept with or without it. `SkipSPIRVValidation` leaves every byte of the output unchanged when `SLANG_RUN_SPIRV_VALIDATION` is not set.
- A capability makes a difference only under the raw option `RestrictiveCapabilityCheck`. Otherwise Slang infers the capabilities that the code needs, such as `abort` and `spvInt64Atomics`, and compiles it with or without them. Under that option, a kernel that calls `abort()` with the profile `spirv_1_5` fails at the load with `E41013`, and the capability `abort` on the target makes it compile.
- Through `link_with_options`, `GLSLForceScalarLayout`, `ForceDXLayout`, and `ForceCLayout` give the same SPIR-V as on the session, but the layout of the linked program that `getLayout` reflects keeps the default offsets, so the code and the reflected layout disagree. `PreserveParameters` gives the same SPIR-V as on the session.

  `VulkanUseEntryPointName` and `DebugInformation` have no effect there. Options that `link_with_options` adds to an object after code or metadata was generated from it for a target have no effect on that target, because Slang creates the target program once and fixes its options then (implementation `source/slang/slang-target-program.cpp:15-21`).

### 3.8. File System and Search Paths

Without a file system in the session descriptor, a session uses the operating system's file system behind a cache that lives as long as the session (implementation `source/slang/slang-session.cpp:2126-2129`). A loaded module is never reloaded, so a session does not see a later change of a file. A relative search path, a relative module path, and an `#include` relative to a relative source path resolve against the working directory of the process (run, on Linux, Windows, and macOS).

`loadModule("foo_bar")` and `import foo_bar` try, in order, the precompiled files `foo_bar.slang-module` and `foo-bar.slang-module`, then the source files `foo_bar.slang`, `foo-bar.slang`, `foo_bar.slang.md`, and `foo-bar.slang.md` (implementation `source/slang/slang-session.cpp:1510-1532`, `:1630-1654`, `:1680-1691`). A name that ends in `.slang` is used as a path (implementation `source/slang/slang-session.cpp:1513-1530`).

Each candidate is searched like a quoted `#include`: an absolute path directly, then relative to the importing file, then in each search path in order. Within that search, any result from the file system other than success or `SLANG_E_NOT_FOUND` ends the search for the candidate (implementation `source/compiler-core/slang-include-system.cpp:92-139`).

The module loader then goes on to the next candidate name on any failure (implementation `source/slang/slang-session.cpp:1706-1714`). So for an import such a result skips the remaining search paths of one candidate, while an `#include`, which has one candidate, fails.

Standard modules are found next to the Slang shared library, in the directory `slang-standard-module-2026.23.1`, by a check of the real file system that a custom file system does not replace (implementation `source/slang/slang-session.cpp:25-48`). Slang also reads or writes files directly for `IModule::writeToFile`, the options `ReferenceModule` and `SPIRVCoreGrammarJSON`, and the check of whether a binary module is up to date. It finds downstream compilers by loading shared libraries by name and by running programs found on `PATH`, as a compile for a host target that ran the system `gcc` showed (run).

A custom file system implements `ISlangFileSystem`, which has the three methods of `ISlangUnknown`, the method `castAs` of `ISlangCastable`, and `loadFile` (header `slang.h:1558-1681`). Slang uses it as follows:

- `castAs` returns a pointer "without reference counting" (header `slang.h:1595-1598`). Slang calls it with an internal identifier of its cache, so an unknown identifier has to give null (implementation `source/slang/slang-session.cpp:2132`).
- Slang calls `queryInterface` with the identifier of `ISlangFileSystemExt` to probe for the extended interface. When an object implements it, Slang uses it without its cache (implementation `source/slang/slang-session.cpp:2145`).
- `loadFile` is "a *binary* load", it receives the path as "a null-terminated UTF-8 string", and on failure "any negative value will do" (header `slang.h:1666-1680`). Slang releases the blob it receives, and discards a blob that a failing `loadFile` wrote (implementation `source/slang/slang-session.cpp:268-271`).
- The cache asks whether a path exists by calling `loadFile`. It treats every failure other than `SLANG_E_NOT_FOUND` as an error that ends the search for the candidate (implementation `source/core/slang-file-system.cpp:744-774`). So a missing file has to return exactly `SLANG_E_NOT_FOUND`.
- The header states no threading rule for a file system.

`ISlangBlob` derives from `ISlangUnknown` only, so its vtable has no `castAs` entry (header `slang.h:1620`). Slang queries a blob that a file system returned for `ISlangCastable`. When the blob does not provide it, Slang wraps the blob in an adapter of its own (implementation `source/core/slang-castable.cpp:9-21`, called at `source/compiler-core/slang-artifact-representation-impl.cpp:54-57`).

A blob that answered the query would receive calls of `castAs` through its `ISlangBlob` vtable, at the entry of `getBufferPointer`.

`slang_createBlob` copies the bytes it receives into a blob that Slang allocates, and it returns null for a size of zero (header `slang.h:5899-5903`, implementation `source/slang/slang-api.cpp:1085-1086`).

### 3.9. Reflection Handles

Reflection consists of 172 C functions over 11 kinds of opaque handle, each kind matching one C++ wrapper class of the header, such as `ShaderReflection`, also named `ProgramLayout` (header `slang.h:3735`), `EntryPointReflection` (`:3624`), `VariableLayoutReflection` (`:3326`), `TypeLayoutReflection` (`:2793`), `TypeReflection` (`:2526`), `FunctionReflection` (`:3450`), and `Attribute` (`:2484`). The count of 172 comes from the bindings of the recorded Slang. The C++ wrappers are inline and are not part of the bindings (Section 4.3 of the sys design).

The user guide separates types from their layouts because "the same type may be laid out differently, depending on how it is used" (documentation `docs/user-guide/09-reflection.md:38`), counts sizes and offsets per parameter category (`:366-370`), and recommends `getGlobalParamsVarLayout` and `EntryPointReflection::getVarLayout` over the flat parameter lists (`:1106-1109`).

Handles point into three owners:

- Program, entry point, variable, and type layouts point into the program layout that the component type owns (Section 3.3).
- Types, variables, functions, and declarations point into syntax trees that the session, a module, or the global session owns (implementation `source/slang/slang-module.h:523`, `source/slang/slang-session.h:234`, `source/slang/slang-session.cpp:734-770`).
- Names point into the global session's name pool or are string literals, and they can be null for anonymous items (implementation `source/slang/slang-reflection-api.cpp:961-978`, `:3225-3240`).

Type layouts that `ISession::getTypeLayout` or `spReflection_GetTypeLayout` creates live in a cache of the session (implementation `source/slang/slang-session.cpp:712`, `source/slang/slang-reflection-api.cpp:1256`). `spReflection_GetTypeLayout` creates the layout in the cache of the program's target, which belongs to the session, and keeps the type pointer that it received (implementation `source/slang/slang-reflection-api.cpp:1247-1257`). So a type of another session would stay referenced from this session's cache after its own session is freed.

With the linked program and the session kept, releasing the entry point left every reflection handle usable, and the module's own layout was a different object from the linked program's (run).

Many reflection functions accept null and return null or 0, and some do not (implementation `source/slang/slang-reflection-api.cpp:4441-4443`, `:5145-5146`, `:4768`). Counts come back as `unsigned int`, `SlangUInt`, or `SlangInt` depending on the function.

Reflection is not a pure read: queries can allocate in the session and take its mutex, and looking up a type by name runs the parser and the type checker (implementation `source/slang/slang-reflection-api.cpp:1157`, `source/slang/slang-linkable.cpp:826-863`). `SlangResourceShape` combines a base shape with flag bits (header `slang.h:2204-2240`).

Two reflection functions of the first version take a pointer besides the handle. `spReflectionVariable_FindUserAttributeByName` takes a global session, and `spReflection_ToJson` takes a compile request, for which it accepts null (implementation `source/slang/slang-reflection-json.cpp:1452`).

The C++ class `FunctionReflection` (header `slang.h:3450`) wraps the functions named `spReflectionFunction_`, which `slang-deprecated.h` declares at lines 764 to 795. Besides the four that the first version wraps, they find a user attribute by position or by name, find a modifier, return the generic container, apply the specializations of a generic, specialize with argument types, and list the overloads of a function. `spReflectionFunction_FindUserAttributeByName` takes a global session, as the function of variables does (header `slang-deprecated.h:774`).

`ShaderReflection` finds a function by name and a function by name inside a type through `spReflection_FindFunctionByName` and `spReflection_FindFunctionByNameInType` (header `slang.h:3808`, `:3813`, `slang-deprecated.h:969`, `:972`). A name that matches several functions returns one handle whose `isOverloaded` is true, and `getOverloadCount` and `getOverload` list the candidates (header `slang.h:3519-3529`). `specializeWithArgTypes` takes a count as `SlangInt` and an array of type pointers (header `slang.h:3511`, `slang-deprecated.h:789`).

`GenericReflection` (header `slang.h:3537`) wraps the functions named `spReflectionGeneric_` of `slang-deprecated.h:818-848`: the name, the type and value parameters as variables, the constraints of a type parameter, the kind of the inner declaration, the outer generic container, the concrete type or integer value of a parameter, and the application of the specializations of another generic. Functions, types, and variables return their generic container (header `slang.h:3498`, `:2714`, `:3312`).

`Modifier` (header `slang.h:3206`) has no methods. `findModifier` returns a non-null pointer exactly when the declaration carries the modifier, so presence is its only information. The identifiers are those of `SlangModifierID` (header `slang.h:2422-2432`): `Shared`, `NoDiff`, `Static`, `Const`, `Export`, `Extern`, `Differentiable`, `Mutating`, `In`, `Out`, and `InOut`.

`findFunctionByName` parses its argument as an expression and checks it, and it returns null when the lookup throws a C++ exception (implementation `source/slang/slang-reflection-api.cpp:1017-1043`, `source/slang/slang-linkable.cpp:942-990`). So `twice<float>` returns the specialized function and `Box<float>.get` returns the method (run). The names `1 + 2`, `Box`, `Box<float>`, a global variable, `float`, `twice<`, and the empty name return null, and `findFunctionByNameInType` on the type `float` returns null (run).

A name that two functions share returned one overloaded handle, whose overloads came out in the reverse of their order of declaration (run). That handle reports no modifier, no user attribute, no generic container, and no parameter, and `specializeWithArgTypes` with no argument types returns null for it (run). For a handle that is not overloaded, `getOverloadCount` returns 1 and `getOverload` returns null at position 0 (run).

`specializeWithArgTypes` on the name `pick`, which declares `int pick(int)` and an overload with two parameters, chose `int pick(int)` for the type `int` and the overload with two parameters for `float` and `float` (run). Three `bool` arguments returned null (run).

A function declared `[Differentiable]` reports `Differentiable` and none of the other ten identifiers of `SlangModifierID`. An `inout` parameter reports both `Out` and `InOut`, and an `out` parameter reports `Out` alone (run).

The return type `T` of an unspecialized generic function has the kind `TypeKind::None` (run). The outer generic container of a generic method `convert<U>` inside `Box<float>` is the generic `Box`, and a generic at the top level of a module has none (run). For `twice<float>`, the concrete type of the type parameter `T` is `float` (run).

`getConcreteIntVal` returns 4 for the value parameter of `Grid<4>` and 0 for that of the unspecialized `sum<let N>` (run), because it returns 0 for every value that is not a constant (implementation `source/slang/slang-reflection-api.cpp:5071-5079`). So 0 does not tell whether the parameter is filled in.

The functions of `spReflectionGeneric_` that take a parameter do not check that it belongs to the generic (implementation `source/slang/slang-reflection-api.cpp:4951-5080`). `GetTypeParameterConstraintCount` and `GetTypeParameterConstraintType` check only that the variable is some type parameter and then look it up in the constraints of this generic (`:4961-4966`, `:4983-4988`). `GetConcreteType` makes a type of any variable (`:5042`), and `GetConcreteIntVal` dereferences the result of a cast to a value parameter without a null check (`:5064-5069`), so a variable that is not a value parameter is a null dereference.

Slang returned the same pointer for a parameter of a generic on every call (run), so a comparison by pointer identifies the parameters of a generic.

`spReflectionFunction_asDecl` returns the declaration of a function, and null for a handle that stands for several overloads (implementation `source/slang/slang-reflection-api.cpp:4524-4531`). `spReflectionDecl_getParent` returns the declaration around another one, and null for that of a module (`:4893-4902`). `IModule::getModuleReflection` returns the declaration of the module (implementation `source/slang/slang-module.cpp:45-48`). Each returns the pointer of the node in the syntax tree, so two pointers are equal exactly when they name one declaration.

The outermost parent of a function of a module, or of a file that it includes with `__include`, is the pointer that `getModuleReflection` returns for the module, and for a function of an imported module or of the core module it is another one (run). The name of the module does not serve for the comparison, because a file that starts with `module other;` reports `other` whatever name the load gave it (run).

`spReflectionDecl_getKind` returns the kind of a structure, a namespace, and a module, and `SLANG_DECL_KIND_UNSUPPORTED_FOR_REFLECTION` for an extension and for an included file (implementation `source/slang/slang-reflection-api.cpp:4806-4839`).

`SlangTypeKind` has no kind for a cooperative matrix or a cooperative vector (header `slang.h:2137`). The cooperative types that code generation used for a target are metadata of the interface `ICooperativeTypesMetadata` (header `slang.h:5342`), which derives from `ISlangCastable` and which the documentation of the header says a caller reaches from an `IMetadata` through `castAs` (header `slang.h:5340`). Its eight methods return four counts and four records by position, each record through an out-parameter with a result code (header `slang.h:5350-5364`), and the lists are empty on a target that lowers cooperative types to arrays (header `slang.h:5333-5336`). The metadata object answers `castAs` for that UUID with a pointer to itself and adds no reference (implementation `source/compiler-core/slang-artifact-associated-impl.cpp:283-305`, `:316-319`).

A SPIR-V program that calls `coopVecMatMul`, compiled with the profile `spirv_1_6` and the capability `spvCooperativeVectorNV`, has target metadata and entry point metadata that answer `castAs` for `ICooperativeTypesMetadata`. Both list the cooperative vector types `Int32` and `Int8` with the size 4, and one cooperative vector combination, on the dynamic route and on the vendored route (run). The metadata of a program without cooperative types also answers `castAs`, with four empty lists (run).

Without the capability, the same program compiles to SPIR-V with empty lists, so Slang lowers the vectors there. GLSL also gives empty lists, and HLSL with the profile `sm_6_9` lists the same records as SPIR-V (run).

A parameter of type `CoopVec<float, 4>` reflects as `TypeKind::Struct` with the name `CoopVec` and the full name `CoopVec<float, 4>` (run). Its element type is null, its element count is 0, and it has no fields, so no reflection function gives its element type or count (run). The neural primitives of `slango` need neither, because a cooperative vector exists only inside a shader there and the kernel takes its matrices as buffers (Section 8.6 of `docs/design/slango.md`), so `reflection` has no kind for such a type.

### 3.10. Process-Level State

`slang_shutdown` frees process-wide tables (implementation `source/slang/slang-api.cpp:278-285`), with the effect that Section 3.4 states. When the environment variable `SLANG_RECORD_LAYER` switches on the record layer, `slang_createGlobalSession2` returns a recording proxy object, and the record layer is a process-wide singleton (implementation `source/slang/slang-api.cpp:261-273`, `source/slang-record-replay/replay-context.cpp:47`). The environment variable `SLANG_RUN_SPIRV_VALIDATION` decides whether Slang validates the SPIR-V that it generates directly (Section 3.7).

### 3.11. What the Vulkan SDK Ships

On Linux, `$VULKAN_SDK/lib` holds the main library, `libslang-glslang-2026.23.1.so`, `libslang-glsl-module-2026.23.1.so`, `libslang-rt.so`, `libgfx.so`, `libdxcompiler.so`, and the directory `slang-standard-module-2026.23.1/`, and it holds no `slang-llvm` library (run). Section 3.7 of the sys design lists the libraries of the SDKs for Windows and macOS.

`checkCompileTargetSupport` returned `SLANG_E_NOT_FOUND` for DirectX bytecode (DXBC), DXBC assembly, Metal library, Metal library assembly, and SPIR-V through WGSL. These are the enumerators `SLANG_DXBC`, `SLANG_DXBC_ASM`, `SLANG_METAL_LIB`, `SLANG_METAL_LIB_ASM`, and `SLANG_WGSL_SPIRV` of `SlangCompileTarget` (header `slang.h:693-717`).

It returned `SLANG_OK` for every other target, and `checkPassThroughSupport` found no LLVM (run). It returned `SLANG_OK` for the host-callable target because a system `gcc` exists, so it can be optimistic (run). DXIL compiled through `libdxcompiler.so` (run).

Without `libslang-glslang`, these results hold (run):

- SPIR-V is produced unoptimized with `SLANG_OK`.
- The first generation of SPIR-V in each global session carries the error wording of Section 3.6.
- `checkCompileTargetSupport` for SPIR-V then returns `SLANG_E_NOT_FOUND`.
- The SPIR-V is not validated, which makes no difference from a run with the library, because the recorded Slang validates SPIR-V only when `SLANG_RUN_SPIRV_VALIDATION` is `1` (Section 3.7).

A missing back end made the call that generates code fail, not the creation of the session (run).

On 2026-12-08 in the development container, on the dynamic route on x86_64 Linux, PTX and host-callable code behaved as follows (run):

- With the CUDA 13.5 toolkit, `checkCompileTargetSupport` returned `SLANG_OK` for PTX, and a compute kernel compiled to PTX. With `/usr/local/cuda` hidden, it returned `SLANG_E_NOT_FOUND`, and code generation for PTX failed with diagnostics that hold `error[E00100]: failed to load downstream compiler 'nvrtc'` and `error[E52002]: pass-through compiler not found`.
- With `g++` on `PATH`, a compute kernel compiled to host-callable code, which `getEntryPointCode` returned as a binary blob. With an empty `PATH`, `checkCompileTargetSupport` returned `SLANG_E_NOT_FOUND`, and code generation failed with diagnostics that hold only `error[E52002]: pass-through compiler not found`, which names no compiler.
- The option `DownstreamArgs` with the name `nvrtc` reached NVRTC: an unknown option failed the generation of PTX with diagnostics that hold `nvrtc 13.5: nvrtc: error : unrecognized option`, and `-I` with a directory that does not exist did not.

The vendored route of `slang-compiler-sys` links a Slang that has no `slang-glslang` of its own. Without the loader of `slang-glslang-sys`, and when the dynamic loader finds no `slang-glslang` shared library, that build behaves as follows on x86_64 Linux (run):

- The generation of SPIR-V succeeds. The output is not optimized, and it is not validated, also with `SLANG_RUN_SPIRV_VALIDATION` set to `1`.
- The first generation in each global session returns diagnostics that begin `error[E00100]: failed to load downstream compiler 'spirv-opt'`, followed by `note[E99996]` lines that name `pthread` and `slang-glslang-2026.23.1`. Later generations in the same global session return no diagnostics.
- Output as SPIR-V assembly fails, and the standard modules are not built.

The statically linked Slang still loads a `slang-glslang` shared library by name when the dynamic loader finds one. It then behaves as the dynamic route does, with no diagnostics and the same optimized SPIR-V (run).

Without the loader, the output of the vendored build therefore depends on the environment. With the loader installed, which this crate does under its feature `vendored` (SLC-34), the loader answers every request for `slang-glslang` with the statically linked functions, so the output does not depend on the environment (SGL-8 of `docs/design/slang-glslang-sys.md`). Which result `checkCompileTargetSupport` returns for SPIR-V and SPIR-V assembly on the vendored build is not established.

### 3.12. Known Upstream Bugs

This is the one list of the known defects of the recorded Slang (Section 1.6). Each row gives the smallest known input, the call, the outcome and the platforms on which it was observed, the source location where it is known, and whether the defect was reported. Every path in the column "Source" is under `source/`.

The crate does not guard against these defects, apart from the exception of Section 1.6.

An agent that meets a new defect adds a row with the next identifier and investigates no further unless the defect blocks its work. A defect that should be reported also gets an entry in the to-do list of upstream reports, `docs/upstream-reports.md`, where its report is drafted as low-priority work and posted only with the owner's go-ahead. An identifier is never reused.

| Identifier | Defect and smallest input | Call | Outcome | Source | Report |
| --- | --- | --- | --- | --- | --- |
| KB-1 | A C++ exception escapes for a type nested past Slang's limit of 128 levels. For `findAndCheckEntryPoint`, with the stage compute: a module that declares `struct S140 { uint x; }`, then `struct Si { S(i+1) inner; }` for i from 139 down to 0, then `void deep(S0 value, uint3 id : SV_DispatchThreadID) {}` without a `[shader]` attribute. For `getLayout` on a module with a chain of N structures, in which `S0` holds `S1` and the last holds one `uint`: `uniform S0 u;` returns at N = 126, escapes at 127, and fails at the load from 128, and `StructuredBuffer<S0> sb;` returns at 126 and escapes from 127. For `getLayout` on a linked program: `void main<T : IValue>(uniform T value)` specialized with `Box` nested 127 levels around `Leaf`, which returns at 126. For `getLayout` on a `StructuredBuffer` of a chain of structures without generics, in which each points to the next: it returns with 62 pointers and escapes with 63. A generic structure that points to itself with a larger type argument has no end, so it always escapes: `struct Box<T> { T value; }; struct G<T> { T value; G<Box<T>>* next; }; StructuredBuffer<G<uint>> b;` | `IModule::findAndCheckEntryPoint`, `IComponentType::getLayout` | The exception escapes, so the crate aborts the process (Section 11.6). Linux, Windows, and macOS, by the tests of `ffi::exceptions`. The inputs with pointers were observed on x86_64 Linux | A fatal diagnostic at the limit (`slang/slang-diagnostics.lua:3812`, `slang/layout-and-binding/slang-type-layout.cpp:5415`, `slang/layout-and-binding/slang-parameter-binding.cpp:4846`) throws, and neither method has a `try` (`slang/slang-module.cpp:116`, `slang/slang-linkable.cpp:120`). By a reading, the layout of a pointer also lays out its pointee (`slang/layout-and-binding/slang-type-layout.cpp:5728-5752`). The process aborts without the text of the diagnostic, so only the depths show that the inputs with pointers meet the same limit. A pointer and its structure take two levels. A type argument that grows by one `Box` at each step takes a third, so such a chain returns with 41 pointers and escapes with 42 | Reported as [SLANG-14448] |
| KB-2 | A C++ exception escapes reflection functions when a length comes from a generic value parameter. The array length and the vector and matrix dimensions of `float data[N]` in `struct Sized<let N:int>`, of `vector<float, N>`, and of `matrix<float, N, 2>`. On the layout of an unspecialized composite whose entry point `main<let M:int>` has the parameter `float values[M]`: the JSON output, and the counts of binding ranges and descriptor sets and the binding range offset of field 0 of its scope type layout | `spReflectionType_GetElementCount`, `GetRowCount`, `GetColumnCount`, `spReflection_ToJson`, `spReflectionTypeLayout_getBindingRangeCount`, `getDescriptorSetCount`, `getFieldBindingRangeOffset`, and, by a reading only, `getExplicitCounterBindingRangeOffset` | The exception escapes, so the crate aborts the process. Linux, Windows, and macOS, by the tests of `ffi::exceptions` | `getIntVal` raises `SLANG_UNEXPECTED` for a value that is not a constant (`slang/ast/slang-syntax.cpp:898`), and the reflection functions have no `try` (`slang/slang-reflection-api.cpp:655`, `:708`, `:730`, `:734`, `:2151`) | Not reported |
| KB-3 | `findTypeByName` crashes the process for some names: `(`, `()`, `(1)`, `((int))`, `Box<volatile>`, `__func_as_type`, `__getAddress::Plain`, and `__packBranch::Plain`, and names nested thousands of levels deep, such as `Box<` 4096 times around `Leaf` on a thread with 512 KiB of stack | `spReflection_FindTypeByName` | A read through a null pointer: `SIGSEGV` on x86_64 Linux, the access violation `0xC0000005` on Windows, and `SIGSEGV`, `SIGBUS`, or `SIGTRAP` on arm64 macOS. The deep names overflow the stack. The outcomes on Windows and macOS were observed in CI | `parseTermFromSourceFile` never sets `parser.currentModule` (`slang/parser/slang-parser.cpp:10694`), which the parser reads at `:9598`, `:9623`, and `:11036`. `visitFuncAsTypeExpr` dereferences null at `slang/semantic-checking/slang-check-expr.cpp:6530`. The faulting lines of `__getAddress` and `__packBranch` are unknown | Not reported |
| KB-5 | A statically linked Slang without `slang-glslang` reports the missing library only in the diagnostics of the first successful generation of SPIR-V in each global session | `getEntryPointCode`, `getTargetCode` | A success with error wording, on x86_64 Linux (Sections 3.6 and 3.11) | `slang/slang-check.cpp:91-178` | Not reported, because it is a behaviour |
| KB-6 | The element count of an array declared without a length is 0, while the header documents `SLANG_UNBOUNDED_SIZE` for it (`slang.h`, `TypeReflection::getElementCount`). A module with `struct U { float b; float a[]; };`, whose field `a` is reached through `findTypeByName("U")`. `float a[0]` gives the same 0, and `float a[3]` gives 3 | `spReflectionType_GetElementCount` | 0, which the crate returns as `LayoutSize::Finite(0)`, so a zero-length array and an array without a length cannot be told apart. Observed on x86_64 Linux on the dynamic route | `return isUnsized ? 0 : ...` (`slang/slang-reflection-api.cpp:653-655`) | Not reported |
| KB-7 | On SPIR-V, the binding of the global constant buffer that Slang reports was 0 in the program below, where the buffer is at binding 2, and was also 0 when the program has none. On the target SPIR-V: `[[vk::binding(0)]] RWStructuredBuffer<float> data : register(u0); [[vk::binding(1)]] RWStructuredBuffer<float> more : register(u1); uniform float k;` with a compute entry point `main` that reads `k` | `spReflection_getGlobalConstantBufferBinding`, which the crate does not wrap (Section 9.2) | 0, while the generated SPIR-V has `OpDecorate %globalParams Binding 2`. The one public call observed to give 2 is `global_params_var_layout()` and then `offset(ParameterCategory::DescriptorTableSlot)`. For a program without global uniform data, the binding is also 0, that offset is 0 as well, and only the kind of the scope's type layout, which is `TypeKind::ConstantBuffer` when the buffer exists, shows whether there is one. Observed on x86_64 Linux on the dynamic route | The function looks for the resource kind `ConstantBuffer` and returns 0 when it finds none (`slang/slang-reflection-api.cpp:5544`), while the allocation for a Vulkan target records the kind `DescriptorTableSlot` (`slang/layout-and-binding/slang-parameter-binding.cpp:3271`) | Not reported |
| KB-9 | The backward derivative of a function is wrong when a `return` or a `break` leaves a `while` loop early and a value used after the loop differs between the early exit and the normal exit. The smallest input is `[Differentiable] float f(float x) { int i = 0; [MaxIters(2)] while (i < 2) { if (i == 1) return x * x; i++; } return 0; }`, called as `var p = diffPair(3.0, 0.0); bwd_diff(f)(p, 1.0);` | `IComponentType::getEntryPointCode` of a kernel with this call, which reports no diagnostic | The gradient `p.d` is 0 instead of 6, because the backward pass takes the value of the normal exit. The function itself and `fwd_diff` are right. These forms were right in every variant tested: a `for` loop with the same `return` or `break`, a `do while` with a `break`, and a `while` loop that ends through its counter or a flag. Observed with Slang 2026.23.1 and 2026.24.2 on x86_64 Linux. A longer input with a `return` gave a wrong value on Vulkan, CUDA, and the CPU | A pass of the automatic differentiation turns the early exit into a flag that it tests in the loop condition (`slang/ir-passes/slang-ir-autodiff-cfg-norm.cpp:597-621`). The code on the exit edge of the condition then overwrites the result with that of the normal exit, which the IR of an instrumented build showed | Reported as [SLANG-15380] |
| KB-10 | Code generation for SPIR-V fails when `bwd_diff` meets a cooperative vector product that `no_diff` marks. The smallest known input is `[Differentiable] float f(float x) { let v = CoopVec<float, 4>(1.0); let y = no_diff coopVecMatMul<float, 4, 4>(v, CoopVecComponentType.Float32, w, 0, CoopVecComponentType.Float32, CoopVecMatrixLayout.RowMajor, false, 16); return y[0] * x; }`, with a matrix buffer `w` and a kernel that calls `bwd_diff(f)` | `IComponentType::getEntryPointCode` | An error with the diagnostic E99999, an internal compiler error. PTX compiles, and the same product inside a function with a hand-written backward derivative compiles for SPIR-V. Observed on x86_64 Linux on the vendored route | Not established | Not reported |
| KB-11 | The backward derivative of a layer of the standard module `slang.neural` does not compile to host-callable code. The input is the two-layer network of `tests/neural/basic-ilayer-ffn-backward-test.slang` with addresses of the type `PointerAddress`, which was not reduced further | Code generation of the kernel for the target `SLANG_SHADER_HOST_CALLABLE` | An error with the diagnostic E99999, "unexpected IR opcode during code emit". The forward pass compiles and gives the right values. Observed on x86_64 Linux on the vendored route | The diagnostic names `rowAddr.atomicAdd` (`standard-modules/neural/inline-vector.slang:172`) | Not reported |
| KB-12 | `coopVecOuterProductAccumulate` and `coopVecReduceSumAccumulate` are documented as atomic, and their fallback for a target without native cooperative vectors is not. The input is a compute kernel on CUDA in which 512 threads accumulate into one row-major `float` matrix | `IComponentType::getEntryPointCode` of the kernel, which reports no diagnostic | Lost updates: the largest error of a gradient element was 75 for a value of 76. The CPU device gave the right sum with 64 threads. Observed on x86_64 Linux on CUDA | The fallback is a plain load and store (`slang/hlsl.meta.slang:35349-35455`) | Not reported |
| KB-13 | Native cooperative vectors for OptiX do not compile through NVRTC with the headers of OptiX 9.0. The input is a ray generation entry point that calls `coopVecMatMulAdd`, compiled to PTX with the capability `optix_coopvec` | `IComponentType::getEntryPointCode` | An error of NVRTC, `identifier "OptixCoopVec" is undefined`. With the guarding macro of the headers defined by hand, the error is `cannot open source file "type_traits"`. Observed on x86_64 Linux only with the capability forced, because slang-rhi adds it from compute capability 9.0 and the adapter has 8.9 | The headers turn cooperative vectors off under NVRTC (`external/optix-dev/include/optix_device.h:2160-2167` of the Slang tree, outside `source/`) | Not reported |
| KB-14 | Code generation for the targets `ptx` and `cuda` fails for a product of a cooperative vector with a matrix in a structured buffer. It fails for a `StructuredBuffer` and an `RWStructuredBuffer` of `float` and for a `StructuredBuffer` of `half`. The smallest known input is `StructuredBuffer<float> w; RWStructuredBuffer<float> result; [shader("compute")] [numthreads(1, 1, 1)] void m() { let y = coopVecMatMul<float, 4, 4>(CoopVec<float, 4>(1.0), CoopVecComponentType.Float32, w, 0, CoopVecComponentType.Float32, CoopVecMatrixLayout.RowMajor, false, 16); result[0] = y[0]; }` | `slangc m.slang -target ptx -entry m -stage compute`, or the creation of the compute pipeline through slang-rhi on a CUDA device | "internal error[E40007]: IR validation failed: CoopVecMatMulAdd input and result operands must have cooperative vector types". Through slang-rhi, Slang then aborts the compilation with E99997. With a `ByteAddressBuffer` or an `RWByteAddressBuffer`, the kernel compiles for both targets, which is a workaround in plain Slang but not in `slango`, which rejects such a kernel on CUDA (Section 6.9 of `docs/design/slango.md`). Every form compiles for SPIR-V. Observed on x86_64 Linux with `slangc` 2026.23.1 of the Vulkan SDK and on the vendored route | Not established | Not reported |
| KB-15 | On CUDA, the layout that reflection gives for the pointee of any pointer `T*` differs from the generated code when the pointee holds a vector of 2 or 4 numbers, a `half3`, a matrix with such rows, a `bool`, a `DescriptorHandle`, or a nested structure that the code pads at its end. The first input, for PTX, is `struct P { float3 a; double b; float4 c; }; uniform P* p; uniform float4* q; [shader("compute")] [numthreads(1, 1, 1)] void main(uint3 t : SV_DispatchThreadID) { p[t.x].c = float4(1); q[t.x] = float4(2); }`. The second is a pointer to `struct { uint8_t p; float4 a; uint8_t b; }`. On the CPU, the layout differs only for a `bool`, a `DescriptorHandle`, and such a nested structure, and it is right for vectors, a `half3`, and matrices of numbers. On both, an `Optional` or a `Tuple` differs when its contents do. The smallest known input for the CPU is a pointer to `Item` in `struct Byte { uint a; uint8_t b; }; struct Item { Byte t; uint8_t c; };`. Another is a pointer to `Instance` in `struct Mesh { float* vertices; uint count; }; struct Instance { Mesh mesh; uint material; };` | The size, stride, and alignment of the element type layout of `p` and `q`, against `IComponentType::getEntryPointCode` for PTX | For `P`, reflection gives 40 bytes, while the code steps by 48 bytes and has `c` at the offset 32. For `float4`, reflection gives the alignment 4, while the code reads and writes 16 bytes at once, which needs the alignment 16. For the second input, reflection gives `a` the offset 4 and the structure 21 bytes, while the code has `a` at the offset 16 and 48 bytes. Reflection gives a `bool` 4 bytes and the code 1, and on CUDA a `half3` 6 and 8. It gives a `DescriptorHandle` 0 bytes, while the code uses 32 for an append or consume structured buffer, 16 for any other structured or byte-address buffer, 16 on the CPU and 8 on CUDA for a `Buffer<T>` or an `RWBuffer<T>`, and 8 for any other resource. A `uint8_t`, a `uint`, and a `half4` have the same size in both. For `Item` on the CPU, reflection gives 6 bytes with `c` at the offset 5, while the code has 12 bytes with `c` at 8, so the code can read past a buffer that is large enough by reflection. For `Instance`, reflection gives `material` the offset 12, while the code has it at 16. On CUDA and the CPU, `slang-rhi` and `slango` refuse a pointee with a value that the code reads from another place, as approved exceptions (RHI-110 and Section 3.1 of `docs/design/slang-rhi.md`). They do not guard against a difference in the alignment alone, as for `float4*` on CUDA. Observed on x86_64 Linux with Slang 2026.23.1. For the second input, `slangc` 2026.24.2 gives the same reflection and the same structure in the CUDA code. The first input was compared with the PTX code and the other layouts for CUDA with those that `nvcc` gives the generated code, both without a dispatch. The layouts for the CPU were compared with those of `g++`. A kernel on the CPU device also wrote through pointers to 21 types, and each byte was at the place that C gives it | By a reading: Slang lays out every pointee with its scalar rules instead of those of the target (`slang/layout-and-binding/slang-type-layout.cpp:5745-5748`). These rules give a `bool` 4 bytes and a vector the alignment of one number (`:224-225`, `:314-325`), and add no padding at the end of a structure (`:372-375`). A `DescriptorHandle` takes the layout of its resource (`:5781-5783`) | Not reported |
| KB-16 | Code generation for SPIR-V gives an invalid module for an array of arrays of a resource. The smallest input is `RWStructuredBuffer<float> table[2][2];` with a compute kernel that writes each element. `Texture2D<float4> n[2][2]` and a nested array of `ConstantBuffer` fail as well, and so does an array inside an array of structures, such as `s[2].a[2]` | `slangc` for the target SPIR-V, or a dispatch of the kernel through slang-rhi on Vulkan | `spirv-val --target-env vulkan1.3` rejects the module. The variable of the buffers is an array of arrays of pointers in the storage class `Uniform`, and that of the textures an array of arrays in `UniformConstant` (`VUID-StandaloneSpirv-UniformConstant-04655`). On the NVIDIA adapter, only `table[0][0]` and `table[0][1]` are written, with no error, and the four textures read 64, 65, 65, and 66 instead of 64 to 67. On lavapipe, the process crashes. Generation through GLSL also fails `spirv-val`. An array of arrays inside a `ParameterBlock` can give a module that passes `spirv-val` and reads through an uninitialized pointer, as the issue states. `table[3]` is right, and so are the nested arrays on CUDA and the CPU. Observed on x86_64 Linux with Slang 2026.23.1 | By a reading that no patch confirmed: `slang/ir-passes/slang-ir-spirv-legalize.cpp:522-530` unwraps one level of arrays only, so the test for a structured buffer at `:626` does not match an inner array. `isSpirvUniformConstantType` at `:461` accepts a nested array of textures, which then stays nested | Reported by others as [SLANG-15056], to which the project added a comment |
| KB-17 | The lookup of a field by name crashes the process for every name in a structure that inherits. The smallest input is `struct B { float x; }; struct S : B { float y; };` and any name in the layout of `S`, such as `y`, `x`, `$base`, or a name that does not exist. The built-in type `TextureFootprint2D` inherits as well and crashes the same way | `spReflectionTypeLayout_findFieldIndexByName` | `SIGSEGV`, in a session for SPIR-V and in one for host-callable code. `TypeLayout::find_field_index_by_name` of this crate, and `offset_of` and `find_offset` of `slang-rhi`, do not make the call for such a structure, as an approved exception (Section 1.6, and RHI-10 of `docs/design/slang-rhi.md`). The iterator `field_layouts` works, which lists `$base` at the offset 0 and `y` at the offset 4. Slang gives the warning E30816 for a user structure that inherits and refuses it in language 2026, where `TextureFootprint2D` still crashes without a diagnostic. Observed on x86_64 Linux with Slang 2026.23.1, each name in a process of its own | By a reading, without a backtrace: the function (`slang/slang-reflection-api.cpp:1500`) calls `matchName(field->getVariable(), name)` for each field in order. The base comes first and is an `InheritanceDecl`, for which `getVariable()` gives null (`slang/layout-and-binding/slang-type-layout.h:876`), and `getReflectionName` uses the pointer without a check (`slang/semantic-checking/slang-check-shader.cpp:3085`). `spReflectionVariable_GetName` handles the case and returns `$base` | Reported as [SLANG-15379] |
| KB-18 | The compiler crashes for the backward derivative of a loop whose condition has `&&` with a flag. The input is `[Differentiable] float f(float x) { float s = x; bool hit = false; [MaxIters(20)] while (s < 100 && !hit) { if (s > 60) hit = true; else s = s * 2; } return s; }`, called in a compute kernel as `var p = diffPair(r[0], 0.0); bwd_diff(f)(p, 1.0); r[1] = p.d;` | `slangc` with `-target hlsl` | A segmentation fault without a message. With the condition `(s < 100) & !hit`, the kernel compiles. Observed with Slang 2026.23.1 and 2026.24.2 on x86_64 Linux | Not established | Not reported |
| KB-19 | The compiler crashes for the backward derivative of a `while` loop with both a `return` and a `continue`. The input is `[Differentiable] float f(float x) { int i = 0; [MaxIters(2)] while (i < 2) { if (i == 1) return x * x; i++; if (i > 50) continue; } return 0; }`, called as `var p = diffPair(3.0, 0.0); bwd_diff(f)(p, 1.0);` | `slangi` | A segmentation fault. Observed with Slang 2026.23.1 and 2026.24.2 on x86_64 Linux | Not established | Not reported |
| KB-20 | The backward derivative of a `while (true)` loop with a `return` inside and an unreachable `return` after it does not compile. The input is `[Differentiable] float f(float x) { float s = x; [MaxIters(20)] while (true) { if (s > 60) return 3 * s; s = s * 2; } return s; }`, with a call of `bwd_diff(f)` | Compiling a program with this call | The internal compiler error E99997, "Unhandled control flow inst". Observed with Slang 2026.23.1 and 2026.24.2 on x86_64 Linux | Not established | Not reported |
| KB-21 | A generic entry point cannot be compiled when its type argument comes from an imported module that declares a global shader parameter and is not in the composition. The smallest input is two files. `tracer.slang` holds `interface I { float f(); } struct Checker : I { float f() { return 7.0; } } RWStructuredBuffer<float> unused;`. `grid.slang` holds `import tracer; RWStructuredBuffer<float> o; [shader("compute")] [numthreads(1,1,1)] void evalGeneric<T : I>(uint3 id : SV_DispatchThreadID) { T t = {}; o[id.x] = t.f(); }`. The composition of `grid` and `evalGeneric` is specialized with `Checker` and linked | `IComponentType::getEntryPointCode` and `IComponentType::getLayout`, through `LinkedProgram::entry_point_code` and `LinkedProgram::layout` | `entry_point_code` fails with the assertion "slang-dictionary.h(325): The key already exists in Dictionary", and `layout` aborts the process. With `tracer` in the composition, or without its global parameter, the entry point compiles. Observed on x86_64 Linux with Slang 2026.23.1 | The assertion is at `core/slang-dictionary.h:325`. Its caller is not established | Not reported |
| KB-22 | A session keeps a module whose load failed because it imports a missing module. The input is the text `import nowhere; import main;`, where only `main` is loaded. It is loaded twice under one name, and then a text without the first import under the same name | `ISession::loadModuleFromSource`, through `Session::load_module_from_source` | The first load fails with E00001. The second returns success with no diagnostics, and the corrected text is refused with E38202. After a syntax or a semantic error, the corrected text loads. Observed on x86_64 Linux with Slang 2026.23.1 | Not established | Not reported |
| KB-23 | The size that reflection gives for the element of a `StructuredBuffer` of an interface without `[anyValueSize]` does not follow the conforming types. The input is a `StructuredBuffer<IShape>`, where `IShape` is such an interface, and one type conformance to it, whose type has 4, 20, or 32 bytes | The size of the element type layout, against `IComponentType::getEntryPointCode` for SPIR-V | Reflection gives 32 bytes for each type, while the stride in the SPIR-V is 24, 40, and 48 bytes. With `[anyValueSize(32)]`, both are 48. Observed on x86_64 Linux with Slang 2026.23.1 | Not established | Not reported |
| KB-24 | An exported link-time type that names itself as its value crashes the process. The input is `extern struct SceneTexture : ITexture = Checker;` in one module, where `Checker` conforms to the interface `ITexture`, and `export struct SceneTexture : ITexture = SceneTexture;` in another | Not known. The renderer project that uses `slango` met the defect when it linked user modules | The stack overflows. Observed by that project with Slang 2026.23.1, on a platform that is not recorded | Not known | Not reported |
| KB-25 | An exported link-time type whose value is its own interface crashes the process. The input is that of KB-24 with `export struct SceneTexture : ITexture = ITexture;` as the export | Not known. The project of KB-24 met the defect in the same way | The process crashes. Observed by that project with Slang 2026.23.1. The kind of crash and the platform are not recorded | Not known | Not reported |
| KB-26 | Generating the code of a fragment entry point corrupts the heap when the entry point uses a global `type_param` without an argument, its metadata was requested before, and another program of the session generated code. The input is three modules. `base` holds `public interface ITex { float eval(float x); } public struct Metal : ITex { public float eval(float x) { return x * 10.0; } } public RWStructuredBuffer<float> results;`. `tp` holds `import base; type_param TG : ITex; [shader("compute")] [numthreads(1,1,1)] void unrelated(uint3 id : SV_DispatchThreadID) { results[id.x] = 1.0; }`. `tpv` holds `import base; type_param TG : ITex; [shader("vertex")] float4 vs(float3 p : POSITION) : SV_Position { return float4(p,1); } [shader("fragment")] float4 fs() : SV_Target { TG t = {}; return t.eval(1.0); }`. `base` is composed and linked with `tp`, and then with `tpv`, each with its entry points and without a type argument. The metadata and then the code of each entry point are requested in order | `IComponentType::getEntryPointCode` for `fs`, after a failed `IComponentType::getEntryPointMetadata`, through `LinkedProgram::entry_point_code` and `LinkedProgram::entry_point_metadata` | The metadata of `fs` fails, and the request for its code ends the process with exit status 134, in 15 of 15 runs. The same shaders linked through `slango` ended with "free(): invalid next size (fast)". Observed on 2026-12-25 on x86_64 Linux with Slang 2026.23.1 | Not established | Not reported |
| KB-28 | A type conformance of an interface to itself crashes the process. The input is a module with `public interface ITex { float eval(float x); }`, whose type `ITex` is given both as the type and as the interface | `ISession::createTypeConformanceComponentType`, through `Session::type_conformance` | A segmentation fault, exit status 139. Observed on 2026-12-25 on x86_64 Linux with Slang 2026.23.1 | Not established | Not reported |
| KB-29 | A C++ exception escapes when an entry point is specialized with a generic type that lacks its own arguments. The input is the module `base` of KB-26 with `public struct Layered<T : ITex> : ITex { public float eval(float x) { T t = {}; return t.eval(x) + 1.0; } }`, and a module with `import base; [shader("compute")] [numthreads(1,1,1)] void g1<T : ITex>(uint3 id : SV_DispatchThreadID) { T t = {}; results[id.x] = t.eval(float(id.x)); }`, whose `g1` is specialized with `Layered` | `IComponentType::specialize`, through `LinkSession::link` of `slango` | The exception escapes, so the crate aborts the process with exit status 134. `Layered<Metal>` works. Observed on 2026-12-25 on x86_64 Linux with Slang 2026.23.1 | `specialize` has no `try` (Section 3.6). What throws is not established | Not reported |
| KB-30 | Specializing a global `type_param` with an interface crashes the process. The input is the module `base` of KB-26 and a module with `import base; type_param TG : ITex; [shader("compute")] [numthreads(1,1,1)] void n(uint3 id : SV_DispatchThreadID) { TG u = {}; results[id.x] = u.eval(float(id.x)); }`, whose `TG` gets the argument `ITex` | Not established. The defect was seen through `LinkSession::link` of `slango` with `with_global_arguments(["ITex"])` | A segmentation fault, exit status 139. That Slang causes it is inferred from KB-28 and KB-29, because no run used `slang-compiler` alone. Seen once in a trial run outside the test suite, on 2026-12-25 on x86_64 Linux with Slang 2026.23.1, and no output was saved | Not established | Not reported |
| KB-31 | A link-time constant takes an exported value of another type without a message. The input is a module with `extern static const int N = 1;` and a compute kernel that writes `float(N)` or `float(N / 2)`, linked with a module that holds `export static const float N = 2.5;` | `IComponentType::link` and code generation, through `LinkSession::link` of `slango` | The link succeeds with no diagnostics. `float(N)` gives 2.5, although `N` is declared as an `int`, and `float(N / 2)` gives 0. Observed on 2026-12-25 on x86_64 Linux with Slang 2026.23.1, on lavapipe | Not established | Not reported |
| KB-41 | Reflection ignores the data layout that a structured buffer names, so it gives other offsets than the generated SPIR-V uses. The inputs, with the scalar layout forced, are `struct S { float a; uint2 h; float b; }; StructuredBuffer<S, Std430DataLayout> x;`, the same with `Std140DataLayout`, and `struct T { bool a; bool c; uint2 h; float b; }; StructuredBuffer<T, CDataLayout> y;` | The field offsets in the element type layout, against `IComponentType::getEntryPointCode` for SPIR-V | For `S`, reflection gives the offsets 0, 4, and 12, and the shader reads 0, 8, and 16 with both layouts. For `T`, reflection gives 0, 4, 8, and 16, and the shader reads 0, 1, 4, and 12. For a `ConstantBuffer` with each layout, the two agree. Observed on x86_64 Linux with `slangc` 2026.23.1. The defect reaches users of `slang-rhi` and `slango` when `h` is a handle. The same compiler, with `-fvk-use-scalar-layout`, gave these results for an `h` of the type `DescriptorHandle<StructuredBuffer<float>>`. For `S` with `Std430DataLayout`, the SPIR-V has the offsets 0, 8, and 16 and the stride 24, and reflection gives 0, 4, and 12 and the size 16. For `T` with `CDataLayout`, the SPIR-V has the offsets 0, 1, 4, and 12 and the stride 16, and reflection gives 0, 4, 8, and 16 and the size 20. No shader ran, so the effect on the shader is derived from these numbers: the crates check the 8 bytes at the offset of reflection, and the shader reads others. With `Std430DataLayout`, the crates check the bytes 4 to 11 of the first `S`, and the shader reads the bytes 8 to 15, which are the second half of the checked handle and `b`. The first half of what the shader reads is the index into the heap (`slang/hlsl.meta.slang:29743`). Here it is 0, because a handle on Vulkan is an index below 2^32, so the shader uses the descriptor 0 instead of the checked one. Because the strides differ, the index of the second element is the field `a` of the third one in the data, an unchecked number. With `CDataLayout`, the index of the first `T` is its field `c`. For an acceleration structure on Vulkan, all 8 bytes are the address, so `b` is half of the address in the first `S` | By a reading: `getStructuredBufferRules` takes no type of the buffer (`slang/layout-and-binding/slang-type-layout.cpp:2164-2175`, `:4546`), while an explicit data layout takes precedence over the option in the generator (`slang/ir-passes/slang-ir-lower-buffer-element-type.cpp:2508-2533`) | Not reported |
| KB-42 | Reflection ignores the attribute `[[vk::offset(...)]]` of a field. The smallest input is `struct S { float a; [[vk::offset(16)]] uint2 h; float b; }; StructuredBuffer<S> x;` | The offset of `h` in the element type layout, against `IComponentType::getEntryPointCode` for SPIR-V | Reflection gives the offset 4, and the shader reads `h` at 16. The user attributes of the field do not list the attribute either. Observed on x86_64 Linux with `slangc` 2026.23.1 | By a reading: the layout of the generator reads the attribute (`slang/ir/slang-ir-layout.cpp:161-165`), and no file under `slang/layout-and-binding/` names it | Not reported |
| KB-43 | The request for the layout of a type crashes the process when the type is, or names at any depth, an `extern` type, with a default or without one, or a global type parameter, even when the linked program defines it. It can also crash for a type that names an `extern` constant as the length of an array, as in the second input of this row. The smallest input is a module with `interface I { float get(); } struct A : I { float x; float get() { return x; } } extern struct E : I = A; StructuredBuffer<E> p;` and a compute kernel that reads `p`, linked, and then the request with the element type `E` of `p` | `spReflection_GetTypeLayout`, through `ProgramLayout::type_layout` of this crate. On a device with descriptors, a descriptor handle whose target names such a type also reaches it when `slang-rhi` creates a pipeline whose code uses the bindless heap (RHI-88 of `docs/design/slang-rhi.md`), which was read in the code and not run. On the CPU and CUDA, `slang-rhi` makes no such request (RHI-110 of that design). When the target is a structured buffer, `slango` reaches it at the load of the module, even when the code does not use the heap (Section 8.9 of `docs/design/slango.md`) | A read through a null pointer. Observed on x86_64 Linux with Slang 2026.23.1, for an `extern` type with a default, such as the `= A` of the input, and for one without a default. The form without a default ended with SIGSEGV for `extern struct E : I; StructuredBuffer<Optional<E>> subject;`, linked with a module that defines `E`, when `slang-rhi` asked for the layout of `E` for a CPU or CUDA target. A global type parameter inside a nested `Optional` crashed in the same way. One test of `extern struct E : I;` inside a structure behind a handle did not crash and gave the right value after linking, so not every such request crashes. A second input also ends the process in `spReflection_GetTypeLayout`, observed on x86_64 Linux: a handle to `StructuredBuffer<Items>` with `struct Item { H h; float v[N]; }`, `struct Items { Item items[2]; }`, and `extern static const int N`, where `H` is a `DescriptorHandle` type. It names no `extern` type, only an `extern` constant, and whether its cause is the same is not known | For the first input, by a reading: `TargetRequest::getTypeLayout` passes a null program layout (`slang/slang-target.cpp:274`), which the layout of such a type reads without a check (`slang/layout-and-binding/slang-type-layout.cpp:4608` for a global type parameter, `:6702` for an `extern` type) | Not reported |
| KB-44 | The load of a module crashes the process for a generic structure that inherits from a structure with a field of that generic. The smallest input is `struct B{D<float> v;};struct D<T>:B{}; uniform D<float> x;` | `load_module_from_source` of this crate | A stack overflow, which ends the process. Without the generic, Slang reports the error E41001, "type contains cyclic reference". Observed once on x86_64 Linux with the recorded Slang | Not established | Not reported |
| KB-45 | Slang reads the image format of a binding range through its leaf variable, which is null for a layout that is itself a texture or an array of textures. The smallest input is the element layout of `ParameterBlock<RWTexture2D<float4>>` with the index 0 | `spReflectionTypeLayout_getBindingRangeImageFormat`, which this crate does not wrap (Section 9.5). `slang-rhi` asks for the variable first, so the crash does not reach a program | Without that check, `SIGSEGV`, a read at the address 0x18, on x86_64 Linux on lavapipe on 2026-12-25 | By reading, without a resolved backtrace: `slang/slang-reflection-api.cpp:2838-2839` uses the variable without a null check, and `:2576` returns null for an empty path | Not reported |
| KB-51 | Slang leaves descriptor set 0 empty in the SPIR-V of a ray tracing program with a callable entry point whose global parameters are only `ParameterBlock`s, so the set number of each block is one too high. The smallest input is `struct O { RWStructuredBuffer<float> c; }; ParameterBlock<O> o; struct D { float v; };`, a ray generation entry point with the body `D d; d.v = 1; CallShader(0, d); o.c[DispatchRaysIndex().x] = d.v;`, and a callable entry point with the parameter `inout D d` and the body `d.v = 5;` | The code generation of the program for SPIR-V. The effect shows at `IRayTracingPassEncoder::dispatchRays` of slang-rhi on Vulkan, because slang-rhi, by a reading, numbers the sets in the order in which it adds them and so binds the block at set 0 | Run on lavapipe on x86_64 Linux on 2026-12-27: the trace writes nothing, and `slango` returned `Ok` in each of 20 runs. For the same defect through slang-rhi, the Khronos validation layer reported `VUID-VkRayTracingPipelineCreateInfoKHR-layout-07990` for set 1. The program works without the callable entry point. It also works with a global `uniform`, a global buffer, or a global `ConstantBuffer` added, which is the way around the defect. Another `ParameterBlock` does not help. No push constant takes part, so the defect is not RKB-123 of `docs/design/slang-rhi.md` | By a reading that no patch confirmed: Slang reserves set 0 for the data of the callable entry point, because `doesEntryPointParameterResourceNeedDefaultSpace` returns `false` for `RayPayload` and `HitAttributes` and has no case for `CallablePayload` (`slang/layout-and-binding/slang-parameter-binding.cpp:4112-4133`). `findOrAddDescriptorSet` of slang-rhi gives the numbers (`external/slang-rhi/src/vulkan/vk-shader-object-layout.cpp:10` of the Slang tree, outside `source/`) | Not reported |
| KB-61 | Code generation for SPIR-V gives an invalid module for the ray flag `RAY_FLAG_FORCE_OMM_2_STATE`. The input is a shader that traces a ray with the flag, which was not reduced further | Code generation of the shader for the target SPIR-V | The module declares no capability for the flag, and Slang offers no name for one. `spirv-val` rejects it: "The ForceOpacityMicromap2StateKHR flag requires the RayTracingOpacityMicromapKHR and RayQueryKHR or RayTracingKHR capabilities". Observed with Slang 2026.23.1 by compiling only, and not run on a device | The flag is a plain constant (`slang/hlsl.meta.slang:21166`). The cause was not traced further | Not reported |
| KB-62 | On OptiX, `TraceRay` passes more payload values than the payload has when the payload takes 9 to 15 or 17 to 31 values of 32 bits. The input is a ray tracing program whose payload is a structure of three `float4` fields, 48 bytes or 12 values, in a pipeline configured for 12 values | The creation of the ray tracing pipeline through slang-rhi on a CUDA device with OptiX, with `maxRayPayloadSize` 48 | OptiX refuses the program with "16 payload values specified in optixTrace, but only 12 values are configured for payload type 0". With `maxRayPayloadSize` 64, the same program ran. Observed on 2026-12-26 on the NVIDIA RTX 4070. An access past the payload was not observed | `optixTraceWithRegs` passes the exact number of values up to 8, then 16 values for 9 to 16, and 32 values for 17 to 32 (`prelude/slang-cuda-prelude.h:4780-5028` of the Slang tree, outside `source/`). The array `regs` has one element for each value of the payload (`:4756`). The branch for 9 to 16 values (`:4951-4981`) always passes `pr.regs[0]` to `pr.regs[15]`, so for 12 values `pr.regs[12]` to `pr.regs[15]` lie past the end of the array. `optixTrace` takes them by reference. By this reading, a larger `maxRayPayloadSize` only removes the error, and the shader still reads and may write memory that is not its own | Not reported |
| KB-63 | The metadata of code for the CPU and CUDA does not report the use of the bindless heap when the shader converts a handle to its resource with `bit_cast`. The smallest input is `uniform DescriptorHandle<StructuredBuffer<float>> h; RWStructuredBuffer<float> output;` and a compute kernel with the body `output[0] = bit_cast<StructuredBuffer<float>>(h)[0];`. An `export` override of `getDescriptorFromHandle` that does the same gives the same result | `IBindlessResourceMetadata::usesBindlessResourceHeap`, through `Metadata::uses_bindless_resource_heap` of this crate | `false` for the targets of the CPU, C++, and CUDA. The conversions that Slang inserts itself, such as those for `*h`, an index, an implicit use, `nonuniform`, and an `Optional`, give `true`. On a CPU device, a kernel whose handle is not set then reads through a null address, and the process crashes, which was observed once. For CUDA, only the generated source was read | Read in the source: `_instUsesBindlessResourceHeap` counts the instructions that read the heap and the casts between a handle and its resource or its bits, such as `kIROp_CastDescriptorHandleToResource`. It has no case for a bit cast (`slang/ir-passes/slang-ir-metadata.cpp:157-190`) | Not reported |
| KB-64 | A `bit_cast<uint2>` of a `DescriptorHandle` does not compile for HLSL. The smallest known input is `uniform DescriptorHandle<StructuredBuffer<float>> list; RWStructuredBuffer<float> output;` and a compute kernel with the body `output[0] = float(bit_cast<uint2>(list).x);` | Code generation of the kernel for HLSL, which the target DXIL also needs | Code generation stops with "internal error[E99999]: unimplemented feature in Slang compiler: unexpected IR opcode during code emit". A user of `slango` on D3D12 gets the kind `Compile` with that text and no source line. The same kernel compiles for SPIR-V, and `uint2(list)` in place of the cast compiles for HLSL. Observed with Slang 2026.23.1 and 2026.24.2 | By a reading that no patch confirmed: the HLSL emitter writes a bit cast only between basic types, and passes any other operand, such as a handle, to `diagnoseUnhandledInst` (`slang/emission/slang-emit-hlsl.cpp:1313-1379`), which reports the text (`slang/emission/slang-emit-c-like.cpp:2501`) | Not reported. No report of the cast out of a handle was found. The issue <https://github.com/shader-slang/slang/issues/13633> and the pull request <https://github.com/shader-slang/slang/pull/14588> cover the cast into a handle |
| KB-65 | A structure with a `DescriptorHandle` to a buffer of itself does not compile for HLSL. The smallest known input is `struct Node { DescriptorHandle<StructuredBuffer<Node>> next; float v; }; StructuredBuffer<Node> nodes;` and a compute kernel that reads `nodes[0].v` | Code generation of the kernel for HLSL, which the target DXIL also needs, and `IComponentType::getLayout` for CPU and CUDA targets | Code generation for HLSL stops with "circularity during codegen", so such a kernel does not load on D3D12. The same kernel compiles for SPIR-V, and a chain of 24 different structures compiles for HLSL. Observed with Slang 2026.23.1 and 2026.24.2. For CPU and CUDA targets, such a structure ends the process, because a C++ exception escapes from `IComponentType::getLayout`. Observed on x86_64 Linux with Slang 2026.23.1 | By a reading that no patch confirmed: the emitter needs the definition of each operand of a structure before the structure itself, and stops when it meets a definition that it has not finished (`slang/emission/slang-emit-c-like.cpp:5504-5517`) | Not reported. The issue <https://github.com/shader-slang/slang/issues/13396> is open for plain pointers. By a reading, its draft pull request <https://github.com/shader-slang/slang/pull/13400> changes only the case of a pointer |
| KB-66 | Reflection shows several types of the core module as structures without fields and gives a field of such a type the size 0 and no place, while the generated C++ and CUDA code gives it a size. The known types are `NativeString`, `NativeRef<T>`, `CoopVec`, `DifferentialPair`, `DifferentialPtrPair`, `NullPtr`, `UntypedResourceHandle`, and, for CUDA, `HitObject`. A `TensorView` is not affected, because its layout has a size. The smallest known input is `struct W { NativeString s; uint2 a; }; ConstantBuffer<W> w;` | `IComponentType::getLayout`, and code generation for C++ and CUDA | Reflection gives `a` the offset 0, while the generated structure begins with `const char* s_0`. On the CPU and CUDA, the shader therefore reads each later field of the structure from another offset than the one at which the program wrote it. The other types shift the later fields in the same way. On the CPU, shaders run through `slang-rhi` and through `slango` showed this for `CoopVec`, `DifferentialPair`, `NullPtr`, and `UntypedResourceHandle`. A `CoopVec` in the elements of a buffer also shifted the later fields there, and the reflected stride is smaller than that of the generated code. By these numbers, an access within the count of elements that the shader sees can lie past the end of the buffer. No such access was run. For `DifferentialPtrPair` on the CPU, and for every type on CUDA, the shift follows from the reflection and the generated code and was not run. On these devices, `slang-rhi` and `slango` refuse a parameter with such a field, as an approved exception to Hard Rule 14 of `AGENTS.md` (RHI-110 and Section 3.1 of `docs/design/slang-rhi.md`). `NativeString` and `NativeRef<T>` were observed with Slang 2026.23.1 and 2026.24, and the other types with 2026.23.1 | By reading: the layout code names none of these types, so it lays each out as a structure from its declared fields (`slang/layout-and-binding/slang-type-layout.cpp:5902-5984`), of which it has none. For `NativeString` and `NativeRef<T>`, this was also read on the `master` of Slang at `1b2fae8b0` of 2026-12-22. The emitters write these two as pointers (`slang/emission/slang-emit-cpp.cpp:304-348`), and the CUDA emitter writes a `HitObject` as an `OptixTraversableHandle` (`slang/emission/slang-emit-cuda.cpp:333-337`) | Not reported. No issue was found for any of these types |
| KB-67 | An entry point with a `DifferentialPair` as a `uniform` parameter of its own ends the process for SPIR-V. The smallest known input is `[shader("compute")] [numthreads(1,1,1)] void run(uniform DifferentialPair<float> g) {}` | Code generation for SPIR-V | A segmentation fault. Observed on x86_64 Linux with Slang 2026.23.1, for `slangc -target spirv` and for each of 25 loads through `slango` on lavapipe. The same type works as a global parameter and in a `ConstantBuffer`. The crates do not guard against it | Not established | Not reported. No issue was found |
| KB-68 | Reflection lays out an `Optional` of an `Optional` as a value and one flag, while the generated code has a flag for each `Optional`. The smallest known input is a value of the type `Optional<Optional<float>>` with a field after it. An `Optional<Optional<float*>>` is not affected, because it has no flag | `IComponentType::getLayout`, and code generation for C++, CUDA, and SPIR-V | On the CPU and CUDA, reflection gives 8 bytes and the code uses 12, so the later fields are at other offsets in the code. `slang-rhi` and `slango` refuse such a type there, as an approved exception (Section 3.1 of `docs/design/slang-rhi.md`). For SPIR-V, reflection gives a field of a buffer after such a value the offset 8, while the code reads it at 12. By a reading, which was not run, the crates could then check a descriptor handle after such a value at one offset while the shader reads it at another. The crates do not guard against it there. Observed with Slang 2026.23.1 by comparing the reported layouts with those that `nvcc` and `g++` give the generated code, without a dispatch. With the output of `slangc` 2026.24.2, reflection and code agree on the CPU and CUDA. The SPIR-V reflection of that version was not read | By a reading of the reflection, the outer `Optional` takes the layout of the inner one | Fixed by the pull request <https://github.com/shader-slang/slang/pull/15199>, merged on 2026-12-16 and part of Slang 2026.24.2 |
| KB-69 | Reflection lays out an `Optional<T>` as a pointer and a flag when `T` only stands for a pointer, while the generated code has no flag. The smallest known inputs are `Optional<T>` with a type parameter or an `extern` type `T` that is linked to `uint*`, and `Optional<Conditional<uint*, true>>`. An `Optional<uint*>` is not affected | `IComponentType::getLayout`, and code generation for C++ and CUDA | Reflection gives 16 bytes and the code uses 8, so the later fields are at other offsets in the code. `slang-rhi` and `slango` refuse such a type on these devices, as for KB-68. Observed with Slang 2026.23.1 by comparing the reported layouts with those that `nvcc` and `g++` give the generated code, without a dispatch. With the output of `slangc` 2026.24.2, a `T` that is linked to `uint*` is still wrong on the CPU and CUDA, and a `T` that is linked to `Optional<uint*>` is right, with 16 bytes in both | By a reading: the layout of an `Optional` leaves out the flag when its declared value type is a pointer or another type with an unused bit pattern (`slang/layout-and-binding/slang-type-layout.cpp:5798-5800`, `slang/semantic-checking/slang-check-decl.cpp:2261-2278`). The test looks at the type as declared, without the type that replaces it, while the code follows the replacement | Not reported |
| KB-70 | On CUDA, reflection gives some vectors of small floats the alignment of the whole vector, while the generated code aligns them like one number. The types are the vectors of 4 `BFloat16`, the vectors of 2 or 4 `FloatE4M3` or `FloatE5M2`, and the matrices that Slang stores in such vectors. The smallest known input is `struct V { uint8_t p; vector<BFloat16, 4> a; uint8_t b; }; uniform V v;` | `IComponentType::getLayout`, and code generation for CUDA | For the input, the code has `a` at another offset than reflection gives. `slang-rhi` and `slango` refuse a parameter with a value that such a type moves, as an approved exception (Section 3.1 of `docs/design/slang-rhi.md`). Observed with Slang 2026.23.1 by comparing the reported layouts with those that `nvcc` gives the generated code, without a dispatch. The output of `slangc` 2026.24.2 is the same in reflection and code | By a reading: the layout rules for CUDA align every vector to its size, apart from those of 3 numbers and of `half` (`slang/layout-and-binding/slang-type-layout.cpp:853-866`). The prelude declares the structures of these vectors without `__align__` (`prelude/slang-cuda-prelude.h:377-380`, `:386-417`), so the compiler aligns them like one number | Not reported |
| KB-71 | On CUDA, a matrix stored by columns among the `uniform` parameters of a compute entry point is stored by rows in the generated code. The smallest known input is such an entry point with the parameters `uniform uint8_t p, uniform column_major float3x4 a, uniform uint8_t b` | `IComponentType::getLayout`, and code generation for CUDA | By the generated code, the shader reads the matrix transposed, also a square one. The crates do not guard against the transposition. A matrix of most other shapes also has another size or alignment than reflection gives, which moves the values after it. `slang-rhi` and `slango` refuse a parameter with such a value, as for KB-70. A `row_major` matrix is not affected. By the same comparison, a matrix stored by columns is not transposed in a global parameter, a constant buffer or a parameter block, a buffer, a pointee, or a ray tracing record. Observed with Slang 2026.23.1 by comparing the reported layouts with those that `nvcc` gives the generated code, without a dispatch. For the `float3x4` of the input, the output of `slangc` 2026.24.2 is the same in reflection and code | By a reading: the `Matrix` of the prelude is an array of rows (`prelude/slang-cuda-prelude.h:988-990`). For CUDA, Slang collects the `uniform` parameters of an entry point into a structure only outside the compute stage (`slang/slang-emit.cpp:1480-1482`, `slang/ir-passes/slang-ir-optix-entry-point-uniforms.cpp:41-53`). A matrix parameter of a compute entry point therefore stays a plain `Matrix` | Not reported |
| KB-72 | An any-hit entry point with a payload that is itself a cooperative vector crashes the compiler. The smallest known input is an any-hit entry point with the parameter `inout CoopVec<float, 4> q`, without a structure around it | Code generation of the entry point. The target was not recorded | A crash of the process. The crates do not guard against it. Observed on x86_64 Linux with Slang 2026.23.1 | Not established | Not reported |
| KB-73 | The request for the layout of a program ends the process when an array of arrays has a length that is an `extern` constant without a value. The smallest known input is `extern static const int N;` with `float x[2][N]`, where no module defines `N` | `IComponentType::getLayout` | The process ends. The crates do not guard against it. Observed on x86_64 Linux with Slang 2026.23.1 | Not established. KB-43 also concerns an array whose length is an `extern` constant, and whether the cause is the same is not known | Not reported |
| KB-74 | The lookup of a field by name crashes the process in a `Tuple`, and in an `Optional` that Slang lays out as one. The smallest known input is `uniform Tuple<float, float> x;` and any name in the layout of `x` | `spReflectionTypeLayout_findFieldIndexByName` | A segmentation fault. The crates guard against it, as an approved exception: `offset_of("x.anything")` of `slang-rhi` returns an error, and `TypeLayout::find_field_index_by_name` returns `Ok(None)` (RHI-10 of `docs/design/slang-rhi.md` and Section 1.6). Observed on x86_64 Linux with Slang 2026.23.1 and 2026.24.2 | By a reading, `matchName` dereferences the variable of each field, and a part of a `Tuple` has none (`slang/slang-reflection-api.cpp:1480`, `:1518`). KB-17 fails at the same place | Not reported |
| KB-75 | The request for the count of rows or columns of a matrix ends the process when a constant of the link gives the count. The smallest known input is `extern static const int N;` with a parameter of the type `matrix<float, N, 4>` | `spReflectionType_GetRowCount`, `spReflectionType_GetColumnCount` | The process aborts. This crate offers both calls, as `Type::row_count` and `Type::column_count`, and does not guard against the abort. `slang-rhi` and `slango` do not make them in the search for refused types. Section 11.6.7 of `docs/design/slang-rhi.md` states where they take the counts from. Observed on x86_64 Linux with Slang 2026.23.1 | Not established. By a reading, the cause is that of KB-2, whose length comes from a generic value parameter | Not reported |
| KB-76 | On CUDA and the CPU, reflection gives some descriptor handles in the elements of a `StructuredBuffer` fewer bytes than the generated code uses, without any pointer. The smallest known input is `struct Item { DescriptorHandle<AppendStructuredBuffer<float>> h; uint n; }; StructuredBuffer<Item> items;`. A `ConsumeStructuredBuffer` is affected on both devices, and a `Buffer<T>` or an `RWBuffer<T>` on the CPU only | `IComponentType::getLayout`, and code generation for C++ and CUDA | Reflection gives the handle of an append or consume buffer 16 bytes, while the code uses 32. On the CPU, it gives the handle of a `Buffer<T>` or an `RWBuffer<T>` 8 bytes, while the code uses 16. The later fields, and the next elements, are then at other offsets in the code. `slang-rhi` and `slango` do not refuse such a buffer, and their documentation states the limit. The sizes in the code are those of KB-15. No kernel with this input was run. By a reading, the same layout rules apply to such a handle or buffer that is itself a parameter, which was not compared with the code | By a reading: the layout rules for both devices give an append or consume buffer the size of a single structured buffer (`slang/layout-and-binding/slang-type-layout.cpp:1590-1594`, `:1669-1677`), while the code holds a structure of two buffers, one for the elements and one for the counter (`slang/ir-passes/slang-ir-lower-append-consume-structured-buffer.cpp:19-50`). A `Buffer<T>` has the layout of a texture, which is one pointer (`:1584-1588` of the first file), while the prelude for C++ declares a pointer and a count (`prelude/slang-cpp-types.h:104-140`) | Not reported |
| KB-77 | On CUDA and the CPU, a structure that leads to itself through a pointer gets two layouts behind a pointer. Inside the recursion, it has the layout of the target, in which a `bool` has 1 byte. Elsewhere, it has the packed layout of KB-15. A type that holds the structure while its layout is unfinished also counts it as empty. The smallest known input is `struct Node { float g; Link l; }; struct Link { Node* next; }; uniform Node o; uniform Link p;`. In a second input, the type behind the pointer holds the structure by value: `struct Link { Node n; double a; }; struct Node { float g; Link* l; }; uniform Link p; uniform Node o;`. With `uniform Link p;` alone, the places in the second input are right | `IComponentType::getLayout`, and code generation for C++ and CUDA | First input, pointee of `p.next`: reflection gives `l` the offset 0 and `Node` 4 bytes, while the code has `l` at 8 and 16 bytes. Second input, pointee of `o.l`: reflection gives both `n`, with 16 bytes, and `a` the offset 0, and `Link` 8 bytes, while the code has `a` at 16 and 24 bytes. `slang-rhi` and `slango` compare each layout and refuse a wrong one, as for KB-15 (RHI-110 of `docs/design/slang-rhi.md`). Observed on x86_64 Linux with Slang 2026.23.1 by comparing the reported layouts with those that `nvcc` and `g++` give the generated code, for the second input with `g++` only, without a dispatch. Slang 2026.24.2 reports the same wrong layouts for both inputs on the CPU and CUDA. Slang 2026.23.1 generates no CUDA code for structures like those of the second input. With `uniform Node o;` alone, it stops with "circularity during codegen". Slang 2026.24.2 generates the code | By a reading: Slang keeps the layouts of one request in a map from the type alone, without the layout rules (`slang/layout-and-binding/slang-type-layout.h:1554`). The context with the scalar rules for a pointee is a copy that keeps the entries of the map (`:1575-1580`), and a type found there is returned whatever the rules are (`slang/layout-and-binding/slang-type-layout.cpp:5432-5435`, `:5745-5749`). A structure enters the map before its fields, without its size (`:5379-5384`, `:5909`), and gets the size only at the end (`:5984`). While `Link` is laid out, its pointer leads to `Node`, whose field `l` finds the unfinished `Link` with the size 0 (`:4998-5012`) | Not reported |
| KB-78 | Reflection gives a value of the type `OutputVertices`, `OutputIndices`, or `OutputPrimitives` the size 0, while the generated C++ and CUDA code stores it as an array. This affects a `uniform` of such a type and a field of one in a `uniform` structure or a `ConstantBuffer`, but not the outputs of a mesh shader entry point. The smallest known input is `struct Q { float a; }; struct H { OutputVertices<Q,3> r; float* p; uint2 n; }; uniform H h;` | `IComponentType::getLayout`, and code generation for C++ and CUDA | Reflection gives `r` 0 bytes and `p` the offset 0, while the generated structure declares `FixedArray<Q_0, 3>` before `p`. The shader therefore reads the later fields from other offsets than the ones at which the program wrote them. `slang-rhi` and `slango` refuse such a parameter on the CPU and CUDA, as for KB-66 (RHI-110 of `docs/design/slang-rhi.md`). Observed with `slangc` 2026.23.1 by compiling only, without a dispatch. Slang 2026.24.2 was not checked | By a reading: the core module declares each type as a structure without fields (`slang/core.meta.slang:2751`, `:2791`, `:2829`), so the layout code lays it out as an empty structure, as for KB-66. A later pass replaces the type by an array (`slang/ir-passes/slang-ir-legalize-mesh-outputs.cpp:10-34`) | Not reported |

The line numbers in the table are those of the recorded commit. The identifiers KB-4 and KB-8 belonged to defects that the recorded Slang does not have, and KB-27 to a second observation of KB-3. The next defect takes KB-79.

## 4. Crate Structure

### 4.1. Package and Dependencies

The crate is the package `slang-compiler` at `crates/slang-compiler/`, a member of the workspace that inherits `[workspace.package]` and the workspace lint table.

SLC-1. The crate MUST depend on `slang-compiler-sys`, and on `slang-glslang-sys` only as an optional dependency, and on no other crate. It MUST NOT depend on wgpu or any other graphics API crate, because every dependency runs on every user's machine and widens the public surface (DEP-2).

SLC-33. The crate MUST have exactly one Cargo feature, `vendored = ["slang-compiler-sys/vendored", "dep:slang-glslang-sys"]`, off by default. The feature selects the vendored route of `slang-compiler-sys` (SCS-50 of the sys design) and brings in the loader that a statically linked Slang needs to optimize SPIR-V (SGL-12 of `docs/design/slang-glslang-sys.md`). Every crate between a user and `slang-compiler-sys` forwards the feature (Section 19.1 of the architecture design), and this crate is the one whose feature also adds the loader.

A graphics dependency would force a GPU stack on users who only compile (ARCH-14, DEP-3). The feature changes how Slang is linked and adds no item to the public API, so code that compiles without it compiles with it (SYS-7). A development dependency for tests is allowed where Section 13 names it.

The crate needs no flag-set helper. Its one combined flag value, the resource shape of Section 9.3, comes only from Slang and is read through methods (Section 6.10).

TYPE-8 of the coding standard requires the `bitflags` crate for a set of flags that a caller combines and passes in. It permits a newtype with one method for each flag for a value that only the foreign library combines and the crate only reads, which is this case.

The first change that adds a function that takes flags that a caller combines adds `bitflags` under TYPE-8 and DEP-2.

### 4.2. Modules and Paths

Every public item has one path (API-10). The wrappers, builders, options, errors, `Diagnostics`, `Compiled`, `TargetIndex`, and the enumerations that a user passes in are at the crate root. The reflection handles, their iterators, and the enumerations that only reflection returns are in the public module `reflection`.

The owning interface pointer, the mapping of result codes, and the Slang call guard are each in their own private module, as UNS-2 requires, and so are the Rust-implemented COM objects when the custom file system of Section 8 adds them.

The crate root opts out of `unsafe_code` with the expectation that Section 4.4 of the coding standard defines.

## 5. Ownership

### 5.1. The Owning Interface Pointer

SLC-2. The crate MUST hold every interface of the Slang API in one crate-private owning interface pointer type, generic over the generated interface type, whose `Clone` calls `addRef` and whose `Drop` calls `release` once, either at once or after the deferral that SLC-28 requires. Code outside that type MUST NOT call `addRef` or `release`, because one type that pairs each `addRef` with one `release` makes a leaked or doubly released reference impossible in safe code (COM-1).

The type offers two constructors: one that adopts the reference that a call returned, and one for a borrowed return that adds a reference first (COM-2). It calls `addRef` and `release` through the generated thunks of `slang-compiler-sys`, one call in each `unsafe` block (COM-13).

It reaches the thunks through a crate-private unsafe trait that the crate implements for each generated interface type that it holds, because the trait `Interface` of `slang-compiler-sys` carries only the identifier of the interface. Every other call of the crate into a Slang interface also goes through its generated thunk.

Section 11.1 states the invariant of this type.

### 5.2. Wrappers and Their Parents

Slang objects do not keep their session alive (Section 3.3), and using one after its session is released crashes (Section 3.4).

SLC-3. Each wrapper MUST hold an owning reference to the object that Slang created it from, as this table states, and MUST declare its own pointer field before the parent field, because a component type that outlives its session reads freed memory (Section 3.4). Rust drops fields in declaration order, so the child is released before the parent (COM-5, OWN-4).

| Wrapper | Interface of the Slang API | Holds |
| --- | --- | --- |
| `GlobalSession` | `IGlobalSession` | Nothing |
| `Session` | `ISession` | Its `GlobalSession` |
| `Module` | `IModule` | Its `Session` |
| `EntryPoint` | `IEntryPoint` | Its `Session` |
| `ComponentType` | `IComponentType` | Its `Session` |
| `TypeConformance` | `ITypeConformance` | Its `Session` |
| `LinkedProgram` | `IComponentType` | Its `Session` |
| `Blob` | `ISlangBlob` | The `Session` of the call that returned it |
| `Metadata` | `IMetadata` | Its `Session` |

A session holds its global session in Slang as well (Section 3.3), but the wrapper holds it too. So the release order does not depend on the implementation detail that Section 3.4 shows to be unsafe: a session that holds the last reference to its global session writes into the global session after it freed it. The fake of Section 13.4 writes into its global session in the same order, so that Miri reports a session that the crate releases after its global session.

A component type that holds another, such as a composite and its children, needs no Rust reference to the child, because Slang counts that reference itself (Section 3.3). The parent references cost two count changes for each child, which is negligible against a compile.

`Blob` and `Metadata` hold the session although they do not depend on it (Section 3.3). That independence rests on an implementation detail of the recorded commit and on one test, not on a documented contract, and the field costs two count changes. This is the sounder choice of Hard Rule 7 of `AGENTS.md`.

Every blob and metadata object comes from a call that has a session, so the field is a `Session`, not an `Option`. A later change may remove the fields, which is not a breaking change.

Every wrapper implements `Clone`, which clones the owning pointers, and every method takes `&self` (COM-10). A clone refers to the same Slang object.

### 5.3. References Returned by Each Call

COM-2 of the coding standard requires this design to record, for each Slang function that the crate calls, whether it adopts, adds a reference to, or borrows the result. This table does so.

| Slang function | What it returns (Section 3) | What the crate does |
| --- | --- | --- |
| `slang_createGlobalSession2`, `IGlobalSession::createSession` | A new reference | Adopts it |
| `ISession::loadModule`, `loadModuleFromSource`, `loadModuleFromSourceString`, `loadModuleFromIRBlob`, `getLoadedModule` | A borrowed return | Adds a reference, then owns it |
| `IModule::findEntryPointByName`, `findAndCheckEntryPoint`, `getDefinedEntryPoint` | A new reference (Section 3.3) | Adopts it |
| `ISession::createCompositeComponentType`, `createTypeConformanceComponentType` | A new reference, which can be an input with one more reference | Adopts it as a handle of its own, and assumes nothing about whether it is a distinct object |
| `IComponentType::specialize` | A new reference, possibly set on failure | Adopts it before it reads the result code, so it releases an output of a failed call |
| `IComponentType::renameEntryPoint` | A new reference | Adopts it |
| `IComponentType::link`, `linkWithOptions` | A new reference, which can be the input object | Adopts it, and assumes nothing about whether it is a distinct object |
| `getEntryPointCode`, `getTargetCode`, `IModule::serialize`, `spReflectionType_GetFullName`, `spReflection_ToJson`, every diagnostics output | A new blob reference, or null, possibly set on failure | Adopts it before it reads the result code. A diagnostics blob and a blob that holds a name or text are copied and released at once |
| `getTargetMetadata`, `getEntryPointMetadata` | A new reference | Adopts it |
| `queryInterface` | A new reference | Adopts it (Section 5.4) |
| `slang_createBlob` | A new reference | Adopts it, passes it to `loadModuleFromIRBlob` as a borrow, and releases it after the call |
| `IComponentType::getLayout`, `IEntryPoint::getFunctionReflection`, every `spReflection*` function that returns a handle | A pointer that is not counted | Borrows it for the lifetime of the wrapper it came from (Section 9.1) |
| `getBuildTagString`, and the string functions of modules and reflection | A pointer to a string that is not counted | Borrows it for the lifetime of its owner, or copies it (Section 6.11) |

The loaders and `getLoadedModule` are the only borrowed returns. The Miri tests on the fake check the counting of every row that the fake models (Section 13.4).

A Rust-implemented COM object, which only the custom file system of Section 8 would add, starts with one reference that the crate owns when the crate passes it to Slang. Slang adds its own references while it uses the object, and the crate releases its reference when the call that passed the object returns (Section 8.4).

### 5.4. Upcasts and the Raw Escape Functions

Composition passes `IComponentType` pointers to Slang. A `Module`, an `EntryPoint`, or a `TypeConformance` obtains its `IComponentType` pointer through `queryInterface` with the generated identifier of `IComponentType` (COM-3, COM-4), never through a pointer cast.

The cast lives in the owning interface pointer. It fails with kind `Unsupported` when the object lacks the interface and with kind `Internal` when Slang reports success with a null output. The crate calls inherited methods, such as `getLayout` on a module, through the generated thunks of the derived interface, which the sys design defines (SCS-10).

SLC-4. Each wrapper MUST offer the raw escape functions of COM-11. These are three functions:

- `unsafe fn from_raw` adopts one reference and takes the parent wrapper that Section 5.2 lists as a second argument.
- `fn into_raw(self)` gives up the reference without releasing it.
- `fn as_raw(&self)` returns the pointer without changing the count.

Pointers are `NonNull` of the generated interface type. `into_raw` of a wrapper that has a parent MUST return the parent wrapper together with the pointer, and `from_raw` takes it back. Otherwise a raw object that holds the last reference to its parent writes into the freed parent when the caller releases it (Section 3.4).

`from_raw` MUST state in its `# Safety` section the conditions of Section 11.7, because a caller who passes a pointer that breaks them causes a use after free or a call through the wrong vtable. Those conditions include the parent and release-order rules that Section 3.4 shows the compiler cannot check. `from_raw` returns the wrapper itself.

The `from_raw` of a wrapper that reads and checks data from Slang when it adopts the object MAY instead return a `Result` that fails, and releases the adopted reference, when the check fails. Otherwise a check that the crate can make at adoption would become a condition of the `# Safety` section, which turns a checkable condition into undefined behaviour.

The wrappers apply SLC-4 as follows:

- `Session::into_raw` returns `(NonNull<ISession>, GlobalSession)`. `Session::from_raw(raw, global, target_count)` takes the number of targets of the session as a third argument, because the session interface has no method that reports it and `Session::target_index` checks against it (Section 6.4).

  The caller of `into_raw` keeps the returned `GlobalSession` until after it releases the raw session, or passes both back to `from_raw`. The documentation of `into_raw` says so with the reason. A caller that drops the parent first takes on the hazard of Section 3.4, which is its responsibility, because every use of a raw pointer is `unsafe`.
- `ComponentType::from_raw(raw, session, entry_point_count)` and `LinkedProgram::from_raw(raw, session, entry_point_count)` take the number of entry points as a third argument. The crate tracks that count instead of reading it from Slang, and checks every entry point position against it (Section 6.7). Their `entry_point_count` methods return it, so that a caller of `into_raw` can call `from_raw` again.
- `Blob::from_raw(raw, session)` returns `Result<Blob>`, because a blob reads its pointer and size once at adoption and checks them (Section 6.7). It fails with kind `Internal`, and releases the blob, when the blob reports a null pointer with a size other than zero or a size larger than a slice can have. Reading lazily instead would make `as_bytes` and the other methods of `Blob` call Slang at every access, and they could then report an unreadable blob only by a panic.
- `GlobalSession::into_raw` returns only the pointer, because a global session has no parent.
- The reflection handles of Section 9.1 offer `as_raw`, so that a user can call a reflection function that the crate does not wrap. `reflection::Type` also offers an `unsafe fn from_raw`, for a type that a function the crate does not wrap returned (Section 9.1).

These functions and `OptionName::new` and `OptionName::as_raw` of Section 7.3 are the only items of the crate whose signatures hold types of `slang-compiler-sys` (FFI-1). The crate root re-exports `slang-compiler-sys` as `slang_compiler::slang_compiler_sys`, so that a caller of these functions names the types of the version that this crate uses, without a dependency whose version could differ.

## 6. Public API

The implementation settles the exact signatures within the names, responsibilities, and contracts of this section and of Sections 7 to 9. Every code block in this document that shows this crate is an illustration of the shape, and the crate's API documentation is the detailed record.

### 6.1. Overview

A user creates a `GlobalSession`, usually one for each thread that compiles, because creating one is slow (Section 3.2). From it the user builds a `Session` with one or more targets. The session loads `Module` values from source text, files found through search paths, or serialized IR.

A module yields `EntryPoint` values. `Session::compose` combines modules, entry points, and type conformances into a `ComponentType`, which can be specialized. `link` on any of them returns a `LinkedProgram`, which is the only type that generates code, as `Blob` values, and metadata.

`layout` returns a `reflection::ProgramLayout`, from which the other reflection handles are reached. Every call that has a diagnostics output returns its value inside `Compiled`, which carries the `Diagnostics` of a successful call, and every failure is an `Error`.

### 6.2. Usage Illustration

This illustration shows the whole flow. It compiles a compute shader from a string to SPIR-V and lists the parameters of its entry point with the kind of each parameter's type.

It reaches the parameters through the variable layout of the entry point and unwraps a constant buffer or parameter block that Slang may have placed around them, as the user guide recommends (Section 3.9). The names in it are the names that this design fixes, and the example of the crate documentation follows it:

```rust
use slang_compiler::reflection::TypeKind;
use slang_compiler::{CompileTarget, Component, GlobalSession, Session, Target};

let source = r#"
    RWStructuredBuffer<float> data;
    [shader("compute")]
    [numthreads(64, 1, 1)]
    void scale(uint3 id : SV_DispatchThreadID, uniform float factor) { data[id.x] *= factor; }
"#;

let global = GlobalSession::new()?;
let session = Session::builder(&global)
    .target(Target::new(CompileTarget::Spirv).profile("spirv_1_5"))
    .build()?;
let spirv = session.target_index(0)?;

let module = session.load_module_from_source("kernels", "kernels.slang", source)?;
if !module.diagnostics.is_empty() {
    eprintln!("{}", module.diagnostics);
}
let module = module.into_value();
let entry_point = module.entry_point("scale")?;
let program = session
    .compose(&[Component::Module(&module), Component::EntryPoint(&entry_point)])?
    .into_value()
    .link()?
    .into_value();

let code = program.entry_point_code(0, spirv)?.into_value();
println!("{} bytes of SPIR-V", code.as_bytes().len());

let layout = program.layout(spirv)?.into_value();
for entry in layout.entry_point_layouts() {
    let Some(scope) = entry.var_layout().and_then(|v| v.type_layout()) else {
        continue;
    };
    let parameters = match scope.kind()? {
        TypeKind::ConstantBuffer | TypeKind::ParameterBlock => scope
            .element_var_layout()
            .and_then(|v| v.type_layout())
            .unwrap_or(scope),
        _ => scope,
    };
    for field in parameters.field_layouts() {
        let name = match field.variable() {
            Some(variable) => variable.name()?.unwrap_or("<unnamed>"),
            None => "<unnamed>",
        };
        let kind = field.type_layout().map(|t| t.kind()).transpose()?;
        println!("{name}: {kind:?}");
    }
}
```

The remaining `?` operators on reflection calls stand for the conversions that can fail: `kind` converts Slang's value into `TypeKind` (SLC-14), and `name` checks the string for UTF-8 (Section 6.11). A handle that Slang can return as null is an `Option` (SLC-20).

The illustration shows the cost of returning diagnostics with the value: five calls of `into_value`. Section 6.8 explains the choice and why it stays.

### 6.3. Global Session

`GlobalSession::new()` creates a global session with Slang's defaults (API-5). `GlobalSession::builder()` returns a `GlobalSessionBuilder` with non-consuming setters (API-6) for whether GLSL input is enabled, as a `Toggle`, and the minimum language version, as a `LanguageVersion`. Its `build()` creates the global session.

The documentation of `glsl` states that the recorded Slang parses GLSL in a module only when the options of the session also set the raw option `AllowGLSL`, which it reads as a Boolean (Sections 3.2 and 3.7).

`build_tag(&self) -> &str` returns the build tag that creation checked (SLC-5), which is `slang_compiler_sys::BUILD_INFO.slang_build_tag`, and makes no call into Slang. A global session adopted through `from_raw` returns the same value without a call, because the caller of `from_raw` guarantees that the Slang of the build information created it (Section 11.7).

`check_target_support(&self, CompileTarget)` returns `Ok(())` when Slang reports that it can produce the target. It returns an error of kind `Unsupported` for every failure that Slang reports, whatever its result code (SLC-11).

It detects a missing glslang library (Section 3.11). It can also report support that code generation then lacks, as it does for host-callable code, so a successful check does not guarantee that code generation succeeds.

The crate reads how Slang is linked only through its feature `vendored`, which decides whether it installs the loader of SLC-34. Its API behaves the same on both routes of `slang-compiler-sys`.

On a statically linked Slang without the loader, Slang loads `slang-glslang` only when the dynamic loader finds a shared library of it, and otherwise returns unoptimized SPIR-V (Section 3.11). This happens when a build enables the feature `vendored` of `slang-compiler-sys` but not that of this crate, such as through a direct dependency on `slang-compiler-sys`.

The only sign of the missing library is the text that begins `error[E00100]: failed to load downstream compiler 'spirv-opt'`. It arrives in the `diagnostics` of the `Compiled` value of the first generation of SPIR-V in each global session, and in no later one.

This is the success with error wording of Section 3.6. So the crate returns it as diagnostics on success (SLC-8) and does not turn it into an error (SLC-9). A caller that ignores the diagnostics of a success does not learn that the SPIR-V is not optimized.

The crate reports a failed generation of SPIR-V assembly with the kind that SLC-11 maps from Slang's failure signal, and a failed load of a standard module as it reports any failed load (Section 6.5).

What `check_target_support` returns on the vendored route is not established (CQ-7). The crate documentation states this limit, with a link to the crate documentation of `slang-compiler-sys`.

A thread may hold any number of global sessions of the crate at once, because Slang documents no limit (Section 3.5). The label SLC-29 is retired and never reused (Section 1.6).

SLC-5. Creating a global session MUST read the build tag of the loaded library through `spGetBuildTagString`, which needs no object (Section 3.3), and MUST compare the tag with `slang_compiler_sys::BUILD_INFO.slang_build_tag` before it builds the descriptor and before it calls `slang_createGlobalSession2`. On a difference, or when the function returns null, the creation MUST return an error of kind `VersionMismatch` whose text names both build tags, and MUST NOT create a global session.

This is the check of ARCH-34 of the architecture design. The build script records the build tag of the headers that it generated the bindings from and compares it with nothing (SCS-52 and SCS-53 of the sys design), so this comparison is the only version check. A library of another Slang build has layouts and vtables that differ from the bindings, so any call through an object that such a library created, including a read of its build tag, is already undefined behaviour, and the check catches a library that the dynamic loader found somewhere other than the SDK whose headers the build read.

The crate is written and tested against the recorded Slang. A build against another Slang, from another SDK or from a fork of `slang-src` that the user patches in (SRC-22 of `docs/design/slang-src.md`), passes this check when the loaded library is the one of the build, and is best effort (ARCH-31). The crate adds no check and no code for another version.

SLC-34. With the feature `vendored`, creating a global session MUST install the loader of `slang-glslang-sys` on the new global session before it returns it, by passing the result of `slang_glslang_sys::loader()` to the generated thunk of `IGlobalSession::setSharedLibraryLoader`, inside `abort_on_exception` like every other call into Slang (SLC-32, SGL-12 of `docs/design/slang-glslang-sys.md`). Without the feature, the crate MUST NOT call `setSharedLibraryLoader`.

`setSharedLibraryLoader` returns `void` in the recorded Slang, so the installation has no result code, cannot fail, and maps no error.

A global session that generated SPIR-V before the installation has already failed to load `slang-glslang` and keeps the failure for its life (Section 3.11), so the installation comes before any other use. A global session adopted through `from_raw` gets no loader, because the caller created it.

The crate-private function that creates a global session takes the loader as an `Option<*mut ISlangSharedLibraryLoader>`. `GlobalSession::new` and `GlobalSessionBuilder::build` reach it through one function that passes the loader of `slang-glslang-sys` with the feature and `None` without it. The unit test on the fake therefore passes a loader of its own and runs under Miri, while the default build never reaches the call. The call of `slang_glslang_sys::loader` is not a call into Slang, so it runs outside `abort_on_exception`, without unsafe code, because the function is a `safe fn` (SGL-13 of `docs/design/slang-glslang-sys.md`).

Creation runs these steps in this order, and the first step that fails ends it:

1. Raise the Slang call guard, which panics on a reentrant call (SLC-28).
2. Read the build tag through `spGetBuildTagString` and compare it with the build information (SLC-5).
3. Build the descriptor from the settings of the builder, and call `slang_createGlobalSession2`.
4. Adopt the new reference (Section 5.3).
5. With the feature `vendored`, install the loader (SLC-34). This step cannot fail.

On a mismatch of the build tag, nothing is created and nothing is released. The crate reads the build tag once, and never again through `IGlobalSession::getBuildTagString`.

The crate does not call `slang_shutdown`, and it offers no function that calls it, because the call breaks every later compile in the process (Section 3.4).

### 6.4. Session Builder and Targets

`Session::builder(&GlobalSession)` returns a `SessionBuilder` that holds a clone of the global session. Its setters take and return `self`, because the builder holds an owning interface pointer (API-6). The builder is `Clone`, so a program can build several sessions from shared settings.

The setters are `target(Target)`, `search_path(impl AsRef<Path>)`, `define(impl Into<String>, impl Into<String>)` for a preprocessor macro, `matrix_layout_mode(MatrixLayoutMode)`, `use_up_to_date_binary_module(Toggle)`, and `options(CompilerOptions)`. The builder has no setter for a custom file system (Section 8).

`target`, `search_path`, and `define` each add one item at each call, in the order of the calls. `matrix_layout_mode`, `use_up_to_date_binary_module`, and `options` replace the value that an earlier call set.

`build(self)` consumes the builder, checks every setting as SLC-6 requires, and creates the session. Section 7.1 states where the builder places each setting in Slang's descriptor relative to the caller's options, and SLC-31 states how it fills the fields of each target.

`Target::new(CompileTarget)` describes one target. Its setters take and return `self`, because `SessionBuilder::target` takes an owned `Target`, so a chain of setters can be its argument (API-6): `profile(impl Into<String>)`, which replaces an earlier profile, `capability(impl Into<String>)`, which adds one capability at each call, and `options(CompilerOptions)`, which replaces earlier options. `Target` is `Clone`, `Debug`, `PartialEq`, `Eq`, and `Hash`. Its equality is structural: two targets are equal when their formats, profiles, capabilities in order, and options are equal, so an unset profile differs from any set one.

A `Target` is plain data and does not validate itself, because profile and capability names can be resolved only through a global session. So `SessionBuilder::build` is the one validating step for the session and its targets.

The builder passes the resolved profile in the field `profile` of `TargetDesc`. It passes each capability as an entry of the option `Capability` with the value of `findCapability`, after the entries of the target's options.

SLC-6. `SessionBuilder::build` MUST check every setting before it calls `createSession`, and MUST NOT create a session when a check fails, because a session created from invalid settings fails later, at a call that does not name the setting that caused it. `build` MUST return an error of kind `InvalidArgument`, with no result code, in each of these cases:

- The builder has no target.
- The options of a target hold an entry of `LanguageVersion`, `WarningsAsErrors`, `EnableWarning`, or `DisableWarning`, whether a typed or a raw setter added it. The recorded Slang never reads these four options from the options of a target (Section 3.7), so without this check a typed setter would compile and do nothing. The error text names the position of the target and Slang's name of the option, and says to set the option on the session.
- A string contains a NUL byte, or a search path is not valid UTF-8.
- A list of options or an array of the descriptor has more elements than Slang's count type holds (SLC-12).

`build` MUST return an error of kind `NotFound`, also with no result code, when Slang does not know the name of a profile or a capability, because `findProfile` and `findCapability` return 0 for an unknown name (Section 3.2).

`build` runs its checks in this order, and the first that fails ends it. The Slang call guard is raised for the whole of `build`, including the checks (SLC-28).

1. The builder has a target.
2. No target's options hold one of the four options of SLC-6, checked target by target.
3. Each search path is valid UTF-8 and has no NUL byte, in the order of the calls.
4. No macro name or value has a NUL byte.
5. No text value of the session's options has a NUL byte.
6. For each target in order, no text value of its options, its profile, or a capability has a NUL byte.
7. For each target in order, Slang resolves the profile with `findProfile` and each capability with `findCapability`. This is the first step that calls Slang.
8. The number of entries of each list of options, and of each array of the descriptor, fits Slang's count type.
9. The builder calls `createSession`, and maps a failure to an error kind as SLC-11 states.

The four options of SLC-6 are the options that the recorded Slang reads only from the session among the typed options of Section 7.2. The raw option `UseUpToDateBinaryModule` is also read only from the session (Section 3.7), but `build` does not reject it in the options of a target. Only the `unsafe` raw setters can place it there, because its typed setter belongs to `SessionBuilder`.

Their safety contract already makes the caller responsible for knowing how Slang reads a raw option (SLC-16). So a raw entry of `UseUpToDateBinaryModule`, or of any other raw option that Slang does not read from a target, is accepted on a target and has no effect there.

`Session` offers these methods:

- `global_session(&self) -> &GlobalSession`.
- `target_count(&self) -> usize`.
- `target_index(&self, usize) -> Result<TargetIndex>`, which checks the position against the count and returns an error of kind `InvalidArgument` with the operation `SelectTarget` past the end.

The session records its target count when `build` creates it, or takes it from the caller of `from_raw` (Section 5.4), because the session interface cannot report it. `Session` is `Clone` and `Debug`, and is neither `Send` nor `Sync` (SLC-21).

`TargetIndex` is a `Copy` newtype with `PartialEq`, `Eq`, `Hash`, `PartialOrd`, and `Ord`, ordered by position, which every call that selects a target takes (TYPE-8). It holds the position in a private field, which `get` returns, and has no public constructor, so only `Session::target_index` creates one.

Each call that takes a `TargetIndex` checks it against the target count of its session again. So a target index from another session that is past the end of this session's targets is reported as `InvalidArgument` and never reaches Slang.

### 6.5. Modules and Entry Points

`Session` loads modules through these methods, each of which returns `Result<Compiled<Module>>`:

- `load_module(&self, name: &str)`, which searches the search paths as Section 3.8 states.
- `load_module_from_source(&self, name: &str, path: impl AsRef<Path>, source: &str)`.
- `load_module_from_ir(&self, name: &str, path: impl AsRef<Path>, ir: &[u8])`.

Each of the two is a thin wrapper over a private function that takes `&Path` (API-13). That function converts the path as `SessionBuilder::search_path` converts a search path, through one crate-private conversion, so a path that is not valid UTF-8 fails with kind `InvalidArgument` and the operation `LoadModule` before any call, with a detail that says that Slang needs UTF-8. A NUL byte in the path fails as for any other text (SLC-15).

`loaded_modules(&self)` returns `Result<LoadedModules>`, a named iterator over the modules that the session holds (API-2), whose items are `Module`. The `Result` comes from the count, which Slang returns as a signed integer that the crate converts with `try_from` (SLC-12). A position at which `getLoadedModule` returns null yields no item (Section 9.2).

A load of a name that the session already loaded with different source fails with kind `Compile` and Slang's diagnostic (Section 3.4). An empty `ir` slice fails with kind `InvalidArgument` before any call, because `slang_createBlob` rejects size zero (Section 3.8). A null blob from `slang_createBlob` fails with kind `Internal`.

A module that no search path holds fails to load with kind `Compile` and the diagnostic `cannot open file`, because Slang reports it as it reports a compile error, with a null return and diagnostics (Section 3.4). Every later load of the same name in the session fails with kind `NotFound` and empty diagnostics, because Slang remembers the failed search and returns null without a reason (Section 3.4). `load_module_from_ir` with bytes that are not a serialized module of the recorded Slang also fails with kind `NotFound` and empty diagnostics, because Slang gives the same signal (Section 3.4).

The `Display` text of a `NotFound` of a load names the module and both causes. The causes are bytes that are not a module of this Slang build, for a load from IR, and an earlier load of the name that failed to find a file in this session. It says that a new session loads it again.

The documentation of each load method states both cases and the recovery, which is a new session (Section 8.5).

`Module` offers these methods, besides the component methods `link`, `link_with_options`, and `layout` of Section 6.6:

- `name(&self)` and `file_path(&self)`, which return `Result<Option<&str>>` (Section 6.11).
- `entry_points(&self)`, which returns the named iterator `EntryPoints` over the entry points that the module defines.
- `entry_point(&self, name: &str) -> Result<EntryPoint>`, which wraps `findEntryPointByName` and fails with kind `NotFound`.
- `entry_point_with_stage(&self, name: &str, stage: Stage) -> Result<Compiled<EntryPoint>>`, which wraps `findAndCheckEntryPoint`.
- `dependency_file_paths(&self)`, which returns the named iterator `DependencyFilePaths`.
- `serialize(&self) -> Result<Blob>`, which serializes the module.
- `decl(&self)`, which returns the declaration of the module (SLC-44).

`findAndCheckEntryPoint` also accepts a function without a `[shader]` attribute. `entry_point_with_stage` fails with kind `Compile` and the diagnostics when Slang reports them, such as for a name that the module does not define. It fails with kind `NotFound` when Slang fails without diagnostics, and with kind `InvalidArgument` for a NUL byte in the name.

A function that carries a `[shader]` attribute was checked at the load, and Slang returns it without another check, whatever the stage (Section 3.6).

For a function whose parameter type nests past Slang's limit of 128 levels, Slang lets a C++ exception escape `findAndCheckEntryPoint`, and the process aborts (Section 11.6). The documentation of `entry_point_with_stage` states this abort (Section 14).

The iterators of a module behave as follows:

- `EntryPoints` implements `ExactSizeIterator`, because it yields exactly as many items as the count. Its items are `Result<EntryPoint>`, because `getDefinedEntryPoint` reports failure through a result code (Section 3.6).
- `LoadedModules` and `DependencyFilePaths` do not implement `ExactSizeIterator`, because a position at which Slang returns null yields no item.
- `DependencyFilePaths` reads the count again before each position, so a count that shrinks during the iteration cannot produce a position past the end. Its items are `Result<Option<&str>>`, as for every path that Slang returns (Section 6.11).
- `entry_points` and `dependency_file_paths` return a `Result` of the iterator, because Slang returns both counts as signed integers (SLC-12).

`EntryPoint` offers the component methods and `function(&self) -> Option<reflection::Function<'_>>`, which returns the function of the entry point, or `None` when Slang returns null (SLC-20). `EntryPoint::name(&self) -> Result<Option<&str>>` returns the name of that function, and `None` when there is no function.

### 6.6. Composition, Specialization, and Linking

`Session::compose(&self, &[Component<'_>]) -> Result<Compiled<ComponentType>>` composes component types. `Component` is a `#[non_exhaustive]` enum of borrows with the variants `Module`, `EntryPoint`, `ComponentType`, and `TypeConformance` (API-9). An enum of borrows is used and not a trait, because it is closed by construction and mirrors no interface hierarchy (COM-12, API-8, SIMP-1). `Component` implements `From` for a reference to each of the four wrappers, so a caller can write `(&module).into()` in place of the variant.

`Session::type_conformance(&self, ty, interface, id_override: Option<u32>) -> Result<Compiled<TypeConformance>>` records that the reflection type `ty` implements the Slang interface type `interface`. `id_override` is `None`, which passes -1, the value by which Slang means no override, or the identifier, which the crate passes unchanged and checks at no point at run time.

The type is `u32`, because the recorded Slang holds the identifier as a 32-bit unsigned integer: it records the override as a sequential identifier that its lowering reads back as an unsigned 32-bit value, and it counts its own identifiers in `uint32_t` (`slang/slang-lower-to-ir.cpp:16301-16303`, `slang/slang-ir-lower-dynamic-dispatch-insts.cpp:2028`, `slang/slang-session.h:264`). Slang reserves `u32::MAX` for the witness of no conformance (`slang/slang-ir-lower-dynamic-dispatch-insts.cpp:1057`), and the crate does not exclude it, because that would need a run-time check again. The conversion to `SlangInt` cannot fail on the 64-bit targets of the bindings.

A type that does not implement the interface fails with kind `Internal`, because Slang reports that case with `SLANG_FAIL` and no diagnostics (Section 3.6). A program obtains a `reflection::Type` from `ProgramLayout::find_type_by_name` or from a layout (Section 9.1).

`ComponentType` offers `entry_point_count(&self) -> usize` (Section 6.7), `specialization_param_count(&self) -> Result<usize>`, `specialize(&self, &[SpecializationArg<'_>]) -> Result<Compiled<ComponentType>>`, where `SpecializationArg` is a `#[non_exhaustive]` enum whose one variant `Type` holds a `reflection::Type`, and the component methods.

It also offers `rename_entry_point(&self, name: &str) -> Result<ComponentType>`, so that one program can hold several specializations of a generic entry point, each under a name of its own. It returns no `Compiled`, because the raw call has no diagnostics output.

SLC-45. `ComponentType::rename_entry_point` MUST fail with kind `InvalidArgument`, without calling Slang, when the component type does not have exactly one entry point or the name contains a NUL byte. Slang checks neither (Section 3.2), so it would give one name to several entry points or cut the name short.

The component methods are inherent methods of `Module`, `EntryPoint`, `ComponentType`, and `TypeConformance` (COM-12): `link(&self) -> Result<Compiled<LinkedProgram>>`, `link_with_options(&self, &CompilerOptions) -> Result<Compiled<LinkedProgram>>`, and `layout(&self, TargetIndex) -> Result<Compiled<ProgramLayout<'_>>>`. `layout` checks the target index against the target count before the call, and calls `getLayout` through the guard of Section 11.6, which aborts the process for the inputs of KB-1 (Section 3.12).

SLC-7. Every method that takes a wrapper or a reflection handle as an argument MUST check that the argument belongs to the same session as `self` before it calls Slang. It MUST return an error of kind `InvalidArgument`, without calling Slang, when it does not.

Slang resolves each such argument against one session's syntax trees and caches. An object of another session points into trees that this session does not hold and that may be freed while this session's caches still refer to them (Section 3.9).

These methods are `Session::compose`, with each `Component`, `ComponentType::specialize`, with each `SpecializationArg`, `Session::type_conformance`, with its type and its interface, and `ProgramLayout::type_layout`, with its type. A method added later that takes such an argument falls under this rule.

`LinkedProgram` is a separate type from `ComponentType`, and only it offers code generation and metadata, because Slang generates code only for a fully specialized and linked component type and otherwise reports an internal assertion (Section 3.2). The two types turn that rule into a compile-time check.

TYPE-4 of the coding standard permits two distinct types in place of a state type parameter for this case. Linking does not consume a component type, which stays usable and can be linked again, and Slang can return the input object itself as the linked program (Section 3.2). Two distinct types give the compile-time check of typestate without its consuming transition.

`link_with_options` adds its options to the option set of the object that it returns, and that object is the input itself whenever the input needs nothing more linked (Section 3.7). The options then stay in the component type that the caller still holds, and repeated calls accumulate them. When the input is a module, or a composite of one module, which is that module (Section 3.2), they stay in the module that the session returns to every later load of its name.

Slang also fixes the options of a program for a target when it first generates code or metadata for that target, so options that a later call adds have no effect on that target (Section 3.7). The method accepts this and documents it, together with the options that act differently there (Section 7.2).

Refusing the call when the result is the input object is rejected, because that is the common case. The composite of the usage flow of Section 6.2 links to itself (Section 3.2), so the refusal would make the method fail in the flow it exists for. A user who needs options for one compile without changing a shared object passes them to a target or to the session instead (Section 7.1).

### 6.7. Code, Blobs, and Metadata

`LinkedProgram` offers `entry_point_code(&self, entry_point: usize, target: TargetIndex) -> Result<Compiled<Blob>>`, `target_code(&self, TargetIndex) -> Result<Compiled<Blob>>`, `entry_point_metadata(&self, entry_point: usize, target: TargetIndex) -> Result<Compiled<Metadata>>`, `target_metadata(&self, TargetIndex) -> Result<Compiled<Metadata>>`, `entry_point_count(&self) -> usize`, and `layout`. The entry point position is checked against the entry point count before the call, and a position past the end fails with kind `InvalidArgument`, because Slang reads and writes out of bounds for such a position (Section 3.6).

The crate tracks the entry point count instead of reading it from Slang, by the rules of Section 3.2. A `Module` and a `TypeConformance` count 0 and an `EntryPoint` 1.

`Session::compose` sums the counts of its parts with checked addition, and fails with kind `InvalidArgument` when the sum overflows. `specialize` and `rename_entry_point` keep the count of their input, and a link keeps the count of the object that it links. `ComponentType` and `LinkedProgram` hold the count and expose it as `entry_point_count`, and their `from_raw` takes it (Section 5.4).

Reading the count from the layout of the program is rejected, because `getLayout` can let a C++ exception escape for a program that links and generates code without an error (Section 3.12, KB-1). The count has to be exact, because a position past the end is memory-unsafe inside Slang.

`entry_point_metadata` fails with kind `Compile` and the diagnostics when code generation for the entry point failed, because Slang reports that case with `SLANG_E_NOT_AVAILABLE` and diagnostics (Section 3.6, SLC-11).

A `Blob` reads the pointer and the size of its bytes from Slang once, when it is created, and checks them there as Section 11.4 states. A null pointer with a size other than zero therefore fails the call that returned the blob, and `as_bytes` returns a plain slice (FFI-5). This relies on what COM-6 already relies on, that the bytes of a blob do not move while the blob lives.

`Blob` offers `as_bytes(&self) -> &[u8]`, borrowed from the blob (COM-6), which its implementation of `AsRef<[u8]>` also returns, and `to_vec(&self) -> Vec<u8>`. It also offers `to_str(&self) -> Result<&str>`, which fails with kind `InvalidUtf8`, and `as_spirv_words(&self) -> Option<&[u32]>`, which returns `None` when the length is not a multiple of four or the bytes are not aligned for `u32`.

`Metadata` offers `is_parameter_location_used(&self, category: ParameterCategory, space: BindingSpace, index: BindingIndex) -> Result<bool>`, whose `space` and `index` are a binding space and a binding number (SLC-12). For Vulkan, a caller passes `ParameterCategory::DescriptorTableSlot` with the descriptor set as the binding space.

`BindingSpace` and `BindingIndex` are `Copy` newtypes over `u64` with `const fn new` and `const fn get`, which the crate root re-exports, so that a caller cannot swap the two numbers (TYPE-8). Of the sub-interfaces that metadata reaches through `castAs`, the crate wraps only the metadata of cooperative types (SLC-39) and the bindless metadata (SLC-65), and leaves the others out (Section 12).

SLC-39. `Metadata::cooperative_types(&self) -> Option<CooperativeTypes<'_>>` MUST call the generated thunk of `castAs` with the UUID of `ICooperativeTypesMetadata` from the trait `Interface` (COM-4), inside `abort_on_exception`, and return `None` for null. `CooperativeTypes<'m>` MUST borrow the `Metadata` and hold the pointer without a reference, and MUST be neither `Send` nor `Sync`. Its methods `matrix_types`, `matrix_combinations`, `vector_types`, and `vector_combinations` MUST each read the count, call the function by position for each position below it, convert each result code through the one mapping of SLC-11, and return `Result<Vec<_>>` of the records below.

`castAs` returns the metadata object itself and adds no reference (Section 3.9), so the borrow of the `Metadata` that owns the reference keeps the pointer valid, and a reference of its own would be a second owner that COM-2 does not need. Each record comes through an out-parameter with its own result code, so an iterator would yield a `Result` for each item, while the lists are short and a `Vec` returns them in one call. The names of the methods leave out the word `cooperative` of Slang's names, because the name of the type already says it.

A failing result code of a record fails with the operation `QueryMetadata`. A value of `SlangScope`, `SlangCooperativeMatrixUse`, or `SlangScalarType` in a record that the header does not list fails with the kind `Unrecognized` and the operation `Reflect`, because the one conversion of SLC-14 for values from Slang reports that operation.

The records are `Copy` passive records with public fields, `#[non_exhaustive]`, at the crate root next to `Metadata`, and keep the names of the structs of `slang.h` (API-3):

- `CooperativeMatrixType` with `component_type: reflection::ScalarType`, `scope: Scope`, `row_count: u32`, `column_count: u32`, and `matrix_use: CooperativeMatrixUse` (header `slang.h:5265`). The field `use` of the header is a keyword in Rust.
- `CooperativeMatrixCombination` with `m`, `n`, and `k` as `u32`, `component_type_a`, `component_type_b`, `component_type_c`, and `component_type_result` as `reflection::ScalarType`, `saturate: bool`, and `scope: Scope` (header `slang.h:5277`).
- `CooperativeVectorTypeUsageInfo` with `component_type: reflection::ScalarType`, `max_size: u32`, and `used_for_training_op: bool` (header `slang.h:5295`).
- `CooperativeVectorCombination` with `input_type`, `input_interpretation`, `matrix_interpretation`, `bias_interpretation`, and `result_type` as `reflection::ScalarType`, `input_packing_factor: u32`, and `transpose: bool` (header `slang.h:5309`).

`Scope` and `CooperativeMatrixUse` mirror `SlangScope` and `SlangCooperativeMatrixUse` (header `slang.h:932`, `:941`) under SLC-14. `Scope` keeps its variant `None`, which Slang returns. The lists are empty for a target that lowers cooperative types to arrays (Section 3.9).

SLC-65. `Metadata::uses_bindless_resource_heap(&self) -> Option<bool>` MUST call the generated thunk of `castAs` with the UUID of `IBindlessResourceMetadata` from the trait `Interface` (COM-4), and return `None` for null, because the metadata then does not report the use of the heap. Otherwise, it MUST return the result of `usesBindlessResourceHeap` (header `slang.h:4955`). Each of the two calls MUST run inside `abort_on_exception`.

The interface pointer carries no reference, as for SLC-39, and the method does not return it, so no value has to borrow the `Metadata`. The result describes the code after lowering and optimization, so a declared `DescriptorHandle<T>` that the code never uses does not count.

The documentation of the method MUST state that `true` does not always mean that the program has to bind a heap, because a target can lower a handle to a native handle or an address, as SPIR-V does for an acceleration structure (Section 11.11.1 of `docs/design/slang-rhi.md`).

### 6.8. Diagnostics on Success

SLC-8. Every method whose raw call has a diagnostics output MUST pass that output, read the blob whether or not the call succeeded, and return its text in the `Error` on failure and in `Compiled` on success. It MUST NOT drop, print, or log the text, because the diagnostics are Slang's only explanation of a failure and the warnings of a successful compile are information the user needs (COM-8).

A method whose raw call has no diagnostics output, such as `Module::entry_point` and `Module::serialize`, returns a plain `Result`.

`Compiled<T>` is a `#[must_use]` passive record with the public fields `value: T` and `diagnostics: Diagnostics` and the method `into_value(self) -> T` (API-10). It is not `#[non_exhaustive]`.

A value and its diagnostics close the meaning of the record, so it carries the lint exception that API-9 permits for such a type, and a caller may build it with a struct literal or take it apart with a pattern.

A field added later is therefore a breaking change.

`Diagnostics` holds the text as a `String`, empty when Slang returned no blob, and offers `is_empty`, `as_str`, and `Display`. It does not implement `Deref` (API-15).

SLC-9. The crate MUST treat the result code as the only signal of success, and MUST NOT turn a successful call into an error because its diagnostics contain error wording, because Slang returns usable output with such wording when an optional library is missing (Section 3.6). A text test would also depend on a format that is not a contract and that options change.

The crate offers `check_target_support` for the case that motivates such a test (Section 6.3).

Diagnostics stay unparsed text, because Slang provides no structured list and its text format changes with options (Section 3.6). A later version can parse the machine-readable format of the option `EnableMachineReadableDiagnostics`.

These alternatives are rejected:

- A callback or sink registered on the session adds hidden state that Slang does not have.
- A tuple of a value and an optional string is unnamed and easy to ignore.
- Storing the last diagnostics on the session is stale state, like Slang's internal error message.
- `Deref` from `Compiled<T>` to `T` would remove the calls of `into_value`, but API-15 forbids it.

The calls of the example that return `Compiled` each want the same thing: print any diagnostics and use the value. One small helper in the example does that, so the crate adds no method to `Compiled` for it.

### 6.9. Errors

SLC-10. The crate MUST have one public error type in the shape of ERR-1, because callers match on the kind and not on text, Slang returns one result code from many calls (ERR-3), and a struct can grow without a breaking change. `Error` MUST be `Send`, `Sync`, and `'static` and MUST expose no type of `slang-compiler-sys` (ERR-2), or it could not cross threads or be upgraded independently.

The type is an opaque struct `Error`, with the alias `Result<T>`. Its accessors are these:

- `kind()`, which returns the `Copy` and `#[non_exhaustive]` enum `ErrorKind`.
- `operation()`, which returns the `Copy` and `#[non_exhaustive]` enum `Operation`.
- `code()`, which returns the Slang result code as `Option<i32>`.
- `diagnostics()`, which returns `&Diagnostics`.
- `source()`, which is reserved for the `io::Error` of a custom file system (SLC-18). No error of the crate has a source while the custom file system is deferred (Section 8).

`ErrorKind` has exactly these eight variants: `InvalidArgument`, `NotFound`, `Compile`, `Unsupported`, `Internal`, `Unrecognized`, `InvalidUtf8`, and `VersionMismatch`. The mapping of SLC-11 and the failures that the crate reports itself, both in this section, say when each is returned.

The kind `FileSystem` of a failure in a custom file system is added together with the custom file system (Section 8), because no call could return it before, and `ErrorKind` is `#[non_exhaustive]`, so adding it then breaks no caller (SIMP-1). The sections of the deferred file system that name it describe the design that adds it.

`Operation` has one variant for each public operation that can fail, named in upper camel case after what the operation does. One variant can cover several methods that perform the same operation: `CreateGlobalSession` covers `GlobalSession::new` and `GlobalSessionBuilder::build`. This table lists each variant with its phrase and its class in the mapping of SLC-11:

| Variant | Phrase | Class in the mapping of SLC-11 |
| --- | --- | --- |
| `CreateGlobalSession` | `create a global session` | Other |
| `CheckTargetSupport` | `produce code for target` | `check_target_support` |
| `CreateSession` | `create a session`, for `SessionBuilder::build` | Other |
| `SelectTarget` | `select target`, for `Session::target_index` | Other |
| `CreateOptionName` | `name compiler option`, for `OptionName::new` | Other |
| `LoadModule` | `load module` | A module loader |
| `ListLoadedModules` | `list the loaded modules` | Other |
| `ReadModuleName` | `read the name of a module` | Other |
| `ReadModuleFilePath` | `read the file path of a module` | Other |
| `ListDependencyFiles` | `list the dependency files of a module` | Other |
| `SerializeModule` | `serialize module` | Other |
| `FindEntryPoint` | `find entry point` | A lookup by name |
| `ListEntryPoints` | `list the entry points of a module` | Other |
| `Compose` | `compose component types` | Other |
| `CreateTypeConformance` | `create a type conformance` | Other |
| `CountSpecializationParams` | `count the specialization parameters` | Other |
| `Specialize` | `specialize a component type` | Other |
| `RenameEntryPoint` | `rename an entry point` | Other |
| `Link` | `link a component type` | Other |
| `GenerateCode` | `generate code` | Other |
| `ReadMetadata` | `read metadata` | Other |
| `QueryMetadata` | `query metadata` | Other |
| `ReadBlob` | `read a blob` | Other |
| `Layout` | `lay out a component type`, for every `layout` | Other |
| `Reflect` | `read reflection`, for the methods of `reflection` | Other |

`code()` is `None` for a failure that Slang signalled by a null return, because inventing `SLANG_FAIL` for it would misreport what Slang said.

The `Display` text follows ERR-4. It consists of these parts, in this order, and each part after the first appears only when the error has it:

1. `cannot` and a lowercase phrase that names the operation, such as `cannot create a global session`.
2. The subject of the call in backticks, such as the name that it was called with, as in ``cannot load module `shapes` ``.
3. The result code that Slang returned, as `(Slang result code 0x82000005)`, with eight hexadecimal digits.
4. A colon and a detail that the crate adds, such as the two build tags of a `VersionMismatch`.
5. A colon, a line break, and the diagnostics.

This example shows the text of an error of kind `Unsupported` from `check_target_support`, which a unit test asserts:

```text
cannot produce code for target `Dxil` (Slang result code 0x82000005)
```

The result code of the third part is the value that `code()` returns.

SLC-11. The crate MUST classify every failure in one private function that takes the operation, the result code or the null return, and the diagnostics, as this table states. The first row that matches decides the kind.

The crate MUST NOT compare raw result codes anywhere else, because a code compared in a second place diverges from the mapping when it changes (COM-7). A non-negative result code is success, whatever its value (Section 3.6).

| Operation | Failure signal | `ErrorKind` |
| --- | --- | --- |
| `check_target_support` | Any negative result code | `Unsupported` |
| A module loader | A null return without diagnostics | `NotFound` |
| Any | `SLANG_E_INVALID_ARG` | `InvalidArgument` |
| Any | `SLANG_E_NOT_FOUND` or `SLANG_E_CANNOT_OPEN` | `NotFound` |
| Any | `SLANG_E_NOT_AVAILABLE` with diagnostics that are not empty | `Compile` |
| Any | `SLANG_E_NOT_IMPLEMENTED`, `SLANG_E_NOT_AVAILABLE` without diagnostics, or `SLANG_E_NO_INTERFACE` | `Unsupported` |
| Any | `SLANG_E_INTERNAL_FAIL` | `Internal` |
| Any | `SLANG_FAIL` or a null return, with diagnostics that are not empty | `Compile` |
| A lookup by name | `SLANG_FAIL` or a null return, without diagnostics | `NotFound` |
| Any other | `SLANG_FAIL` or a null return, without diagnostics | `Internal` |
| Any | Any other negative code, named in the header of the recorded Slang or not, such as `SLANG_E_OUT_OF_MEMORY` | `Unrecognized` |

The rows for one operation exist because Slang's result code does not say what the caller needs:

- `checkCompileTargetSupport` signals a target that it cannot produce with `SLANG_E_NOT_FOUND` (Section 3.11), which the general rows would report as `NotFound`.
- A module loader returns null without diagnostics after an earlier failed search for the same name (Section 3.4).
- `getEntryPointMetadata` returns `SLANG_E_NOT_AVAILABLE` with diagnostics when code generation failed (Section 3.6), which is a compile error and not a missing feature.

The crate reports these failures itself, before or after a call:

- `InvalidArgument` (FFI-4), for these cases:
  - An interior NUL byte in a string.
  - A path that is not UTF-8.
  - A position or target index out of range.
  - An empty IR slice.
  - An object of another session (SLC-7).
  - An option name that names no option (Section 7.3).
  - A session without a target.
  - An option in the options of a target that Slang reads only from the session (SLC-6).
  - A length that does not fit Slang's count type (SLC-12).
- `InvalidUtf8`: text from Slang that is not UTF-8, where Section 6.11 requires valid UTF-8.
- `Unrecognized`: a value of an enumeration that the header of the recorded Slang does not list (Section 6.10).
- `VersionMismatch`: a loaded library whose build tag differs from that of the build information (SLC-5).
- `NotFound`: a profile or capability that Slang does not know (SLC-6).
- `Internal`: a number from Slang that does not convert to the crate's type, such as a negative count (SLC-12).

A reentrant call has no error kind, because the method panics before it calls Slang (SLC-28). A C++ exception that escapes Slang has no error kind either, because the process aborts (Section 11.6).

The text of an error never embeds bulk input that the caller passed, such as source text, because a text of unbounded size in an error would be copied into every log that prints it. A subject quotes a module or entry point name, an option number, a target format, a position, or a count, and a detail quotes the build tag of Slang or counts. The error of a NUL byte names what holds it and the position of the byte, as in `the source contains a NUL byte at byte 10000, which Slang cannot take`.

The crate does not read `slang_getLastInternalErrorMessage`, because the message is never cleared, so it can belong to an earlier call, and its text also appears in the diagnostics of the call that raised it (Section 3.6).

### 6.10. Indexes, Counts, and Enumerations

SLC-12. The crate MUST use these types:

- `usize` for every count and every position in a list, such as entry points, parameters, fields, and targets.
- The newtypes `BindingSpace` and `BindingIndex` over `u64` for every binding space and every binding number, inside an `Option` where Slang can return a size sentinel for it (SLC-13).
- The struct `reflection::LayoutUnits` for every size, stride, alignment, and offset of a layout.
- The newtype `TargetIndex` for a target.

It MUST convert from Slang's integer types with `try_from` and checked arithmetic, because Slang mixes `unsigned int`, `SlangUInt`, and `SlangInt` for the same concepts (Section 3.9). It MUST also convert each length that it passes to Slang, such as the number of targets or of option entries of a descriptor, with `try_from`, and report a length that does not fit as an error of kind `InvalidArgument`.

A silent truncation turns a malformed size into an out-of-bounds access (TYPE-5). A truncated length makes Slang read fewer elements than the caller passed. A size read without its parameter category counts registers as bytes (TYPE-8).

`reflection::LayoutUnits` is a `Copy` passive record with the public fields `category: ParameterCategory`, the category that the call counted in, and `amount: LayoutSize` (SLC-13). It is the simpler of the two forms that TYPE-8 allows here. The layout unit depends on the parameter category (Section 3.9), and one newtype for each category would multiply the types without adding a check that the pair does not give.

A binding space and a binding number, such as the `space` and `index` of `Metadata::is_parameter_location_used`, hold a `u64`. They are numbers that the shader or Slang assigns in the target's binding model, not positions in a list that the crate holds.

Slang passes them as `SlangUInt`, which is 64 bits on every target that the bindings allow, so the conversion with `try_from` cannot fail there. Each is a newtype of its own, because the two numbers are distinct units that a caller could otherwise swap without an error (TYPE-8).

SLC-13. An accessor whose Slang function can return `SLANG_UNBOUNDED_SIZE` or `SLANG_UNKNOWN_SIZE`, which includes the size of a type layout and the element count of an array type, MUST return the enum `reflection::LayoutSize` with the variants `Finite(u64)`, `Unbounded`, and `Unknown`, directly or inside `LayoutUnits`. An accessor of a binding space or a binding number instead returns `None` for either sentinel, and the newtype of SLC-12 otherwise. `LayoutSize::finite` returns the number as an `Option<u64>`, with `None` for both sentinels.

A sentinel returned as a number reads as a huge size. Code that allocates or indexes by it fails or reads out of bounds.

SLC-14. Every enumeration that a user passes to Slang MUST be a `#[non_exhaustive]` Rust enum converted to the raw value with an explicit `match` in a crate-private function, so that adding a variant is not a breaking change. Every value that comes back from Slang MUST be converted into a Rust enum with an explicit `match` inside a crate-private fallible function that returns an error of kind `Unrecognized` for a value that the header of the recorded Slang does not list.

The crate MUST NOT offer either conversion as a public trait implementation, such as `TryFrom` from a raw type, because that would put a type of `slang-compiler-sys` into the public API. FFI-1 forbids that, and Section 5.4 names the only functions that take or return such types. The crate MUST NOT produce a Rust enum by a cast or a transmute from a foreign integer, because such a value without a variant is undefined behaviour (TYPE-6, FFI-10, API-9).

The enumerations are `CompileTarget`, `MatrixLayoutMode`, `LanguageVersion`, `Stage`, `OptimizationLevel`, `DebugInfoLevel`, `FloatingPointMode`, `LineDirectiveMode`, `ParameterCategory`, `Toggle`, `Scope`, `CooperativeMatrixUse`, and, in `reflection`, `TypeKind`, `ScalarType`, `ResourceAccess`, `ResourceBaseShape`, `BindingType`, `LayoutSize`, `ModifierId`, and `DeclKind`. `ParameterCategory`, `Stage`, and `MatrixLayoutMode` are converted in both directions.

These three have no variant for `SLANG_PARAMETER_CATEGORY_NONE`, `SLANG_STAGE_NONE`, or `SLANG_MATRIX_LAYOUT_MODE_UNKNOWN`. Their conversions from Slang return an `Option` instead, with `None` for the placeholder. So a user cannot pass a placeholder back into Slang, such as a stage of none to `entry_point_with_stage`.

Each enumeration that mirrors a Slang enumeration has one variant for each distinct value of the enumerators of the header of the recorded Slang that are not marked deprecated, named after the enumerator in Rust case without its prefix (API-3), with these exceptions:

- An alias, which is an enumerator defined as another enumerator, such as `SLANG_STAGE_PIXEL` for `SLANG_STAGE_FRAGMENT` or `SLANG_PARAMETER_CATEGORY_VERTEX_INPUT` for `SLANG_PARAMETER_CATEGORY_VARYING_INPUT`, gets no variant. Its value has the variant of the enumerator that it is defined as, and that variant's documentation names the alias (header `slang.h:928`, `:2347-2348`).
- A sentinel, which counts the enumerators, such as `SLANG_STAGE_COUNT`, `SLANG_TYPE_KIND_COUNT`, `SLANG_PARAMETER_CATEGORY_COUNT`, or `SLANG_PARAMETER_CATEGORY_COUNT_V1`, gets no variant, and a value from Slang that equals only a sentinel is `Unrecognized` (header `slang.h:925`, `:2160`, `:2339`, `:2349`).
- A placeholder that means no value, such as `SLANG_LANGUAGE_VERSION_UNKNOWN`, gets no variant in an enumeration that only a user passes in. An enumerator `NONE` that Slang returns, such as `SLANG_TYPE_KIND_NONE` for a function without a result, keeps its variant.
- `LanguageVersion` has the variants `Legacy`, `V2025`, `V2026`, and `V202C`, for the values 2018, 2025, 2026, and 2027. `SLANG_LANGUAGE_VERSION_202A` and `_202B` are second names of 2025 and 2026, and `DEFAULT`, `LATEST`, and `NEXT` name other versions in each Slang release. A variant named after one of them would therefore change its meaning with a later recorded Slang without a change of the crate's API (header `slang.h:5852-5873`).

`CompileTarget` is the other exception. It lists the targets that need no downstream compiler that the SDK lacks, which are `Spirv`, `SpirvAssembly`, `Glsl`, `Hlsl`, `Wgsl`, `Metal`, `CppSource`, `CudaSource`, and `Dxil`, for `SLANG_SPIRV`, `SLANG_SPIRV_ASM`, `SLANG_GLSL`, `SLANG_HLSL`, `SLANG_WGSL`, `SLANG_METAL`, `SLANG_CPP_SOURCE`, `SLANG_CUDA_SOURCE`, and `SLANG_DXIL` (Section 3.11), and the two targets of the CUDA and CPU devices of slang-rhi.

SLC-42. `CompileTarget` MUST offer `Ptx`, for `SLANG_PTX`, and `ShaderHostCallable`, for `SLANG_SHADER_HOST_CALLABLE`, because slang-rhi compiles to these targets for a CUDA and a CPU device, and `slang-rhi` reproduces the session of such a device (RHI-43 of `docs/design/slang-rhi.md`). The documentation of each variant MUST name the downstream compiler that its code generation needs: NVRTC of the CUDA toolkit for `Ptx`, and a C++ compiler of the system for `ShaderHostCallable`, because the vendored and the dynamic Slang have no slang-llvm (Section 3.11). It MUST state that a session with the target builds without that compiler and that the generation of code then fails with diagnostics.

`ShaderHostCallable` keeps the word `Shader` of Slang's enumerator, because Slang also has the target `SLANG_HOST_HOST_CALLABLE`. A missing back end makes the call that generates code fail and not the creation of the session (Section 3.11), so a program learns of a missing NVRTC or C++ compiler from the diagnostics of that call. The code of `ShaderHostCallable` is a shared library that Slang builds and that the process loads, and it is not reproducible byte for byte between two compilations (Section 3.2 of `docs/design/slang-rhi.md`).

`LanguageVersion`, `OptimizationLevel`, and `DebugInfoLevel` also derive `PartialOrd` and `Ord`, because their values are ordered by meaning and Slang encodes them as increasing integers: `Legacy` < `V2025` < `V2026` < `V202C`, `None` < `Default` < `High` < `Maximal`, and `None` < `Minimal` < `Standard` < `Maximal` (header `slang.h:960-965`, `:989-993`, `:5852-5873`). The order of declaration is the order of the raw values, and the documentation of each type states the order and that a later variant takes its place in it (API-7).

`Toggle` has the variants `On` and `Off` and replaces every `bool` parameter (TYPE-2). Every enumeration that mirrors one of Slang keeps Slang's name without its prefix (API-3), such as `CompileTarget` for `SlangCompileTarget` and `MatrixLayoutMode` for `SlangMatrixLayoutMode`. `reflection::ResourceShape` is a newtype, not an enum, because Slang's value combines a base shape with flag bits (Section 3.9): its method `base()` converts the base shape fallibly, and one method for each flag bit of the header of the recorded Slang tests that bit.

### 6.11. Strings

SLC-15. The crate MUST pass every string to Slang as a `CString` that lives until the call returns, and MUST report an interior NUL byte as an error of kind `InvalidArgument`. A string that Slang reads after its buffer is freed is a use after free. A truncated string would name a different module or option than the user wrote (FFI-4).

A string that Slang returns is read as `&CStr`, tied at once to the lifetime of its owner (Section 3.3), and checked for UTF-8. A name or path accessor returns `Result<Option<&str>>`, where `None` means that Slang returned null and an error of kind `InvalidUtf8` means that the bytes are not UTF-8. The private module `strings` holds this one reading, together with the one conversion of SLC-15.

Diagnostics are the exception: they are converted lossily, with each invalid sequence replaced by U+FFFD, and the documentation of `Diagnostics` says so. An error must not be lost to a second error about the encoding of its own text.

## 7. Compiler Options

### 7.1. One Options Type

`CompilerOptions` is one `Clone`, `Debug`, `Default`, `PartialEq`, `Eq`, and `Hash` type that holds a list of option entries with owned strings. It serves the session, each target, and `link_with_options`, because Slang uses one encoding in all three places (Section 3.7). Its setters take and return `self` and are `#[must_use]`, because `Target::options` and `SessionBuilder::options` take an owned value, so a chain that starts at `CompilerOptions::new()` can be their argument (API-6).

Its equality is structural (API-7). Two option lists are equal only when they hold the same entries in the same order, because Slang applies the entries in order, and an option that is never set differs from one that is set to Slang's default value. `GlobalSessionBuilder` and `Target` derive the same three traits with the same structural meaning, and `GlobalSessionBuilder` treats each setting that is never set as different from one set to Slang's default.

The crate converts the list into Slang's entries for the duration of the call that passes them, which is enough because Slang copies them (Section 3.2). Section 11.4 states how the crate owns that memory during the call. The setters cannot fail (API-6), so a NUL byte in a text value is reported by the call that takes the options, such as `SessionBuilder::build` (SLC-6).

Slang reads an option that holds one value from its first entry (Section 3.7), so the order of the entries decides which value applies. The crate fixes that order as follows:

- A typed setter removes every entry of its option that the list holds, including one that a raw setter added, and then adds its own. Its value therefore applies over a raw entry of the same option, whether the raw entry was added before or after it, and the last typed call applies.
- The three warning setters add an entry at each call and remove nothing, because Slang applies every entry of those options.
- The raw setters add an entry at each call and remove nothing. For an option that holds one value, a raw entry applies only when the list holds no earlier entry of that option.
- The entries of the session start with the entry of `SessionBuilder::use_up_to_date_binary_module`, when it was called, followed by the entries of `SessionBuilder::options` in their order, so the builder's setting wins over a raw entry of the same option.
- `SessionBuilder::matrix_layout_mode` sets the field `defaultMatrixLayoutMode` of the descriptor, which Slang uses only when no entry of the session sets a matrix layout (Section 3.7), so a raw entry wins over it.
- `SessionBuilder::search_path` and `SessionBuilder::define` set the fields `searchPaths` and `preprocessorMacros`, which Slang applies before the entries of the session (Section 3.7).
- The entries of a target are the entries of `Target::options` in their order, followed by one entry of `Capability` for each call of `Target::capability`.
- Slang applies the entries of a target over the options that the target inherits from the session (Section 3.7). So the target's value wins over the session's for every option that Slang reads from the target. SLC-31 extends that rule to the four settings that Slang takes from fields of `TargetDesc`.

This answers Q-14 of the architecture design. Compile options are exposed as typed setters on the builders and on `CompilerOptions` for the options of Section 7.2. Every other option is exposed through an unsafe raw setter (Section 7.3).

Slang validates neither the name nor the kind of an option (Section 3.7), so the typed layer is the only validation there is.

Exposing every option typed is rejected, because most are internal, command-line only, or undocumented. Offering only the raw setter is rejected, because it validates nothing.

### 7.2. Typed Options of the First Version

This table lists every typed option. Each value type that is an enumeration follows SLC-14, and `Toggle` replaces each `bool`.

| Setting | Method | Slang field or option | Value |
| --- | --- | --- | --- |
| GLSL input | `GlobalSessionBuilder::glsl` | `SlangGlobalSessionDesc::enableGLSL` | `Toggle` |
| Minimum language version | `GlobalSessionBuilder::min_language_version` | `SlangGlobalSessionDesc::minLanguageVersion` | `LanguageVersion` |
| Target | `SessionBuilder::target` | `SessionDesc::targets` | `Target` |
| Search path | `SessionBuilder::search_path` | `SessionDesc::searchPaths` | `impl AsRef<Path>` |
| Preprocessor macro | `SessionBuilder::define` | `SessionDesc::preprocessorMacros` | Name and value |
| Default matrix layout | `SessionBuilder::matrix_layout_mode` | `SessionDesc::defaultMatrixLayoutMode` | `MatrixLayoutMode` |
| Use an up-to-date binary module | `SessionBuilder::use_up_to_date_binary_module` | Option `UseUpToDateBinaryModule` (115), in `SessionDesc::compilerOptionEntries` | `Toggle` |
| Session options | `SessionBuilder::options` | `SessionDesc::compilerOptionEntries` | `CompilerOptions` |
| Target format | `Target::new` | `TargetDesc::format` | `CompileTarget` |
| Profile | `Target::profile` | `TargetDesc::profile`, resolved with `findProfile` | Name |
| Capability | `Target::capability` | Option `Capability` (39), with the value of `findCapability` | Name |
| Target options | `Target::options` | `TargetDesc::compilerOptionEntries` | `CompilerOptions` |
| Language version | `CompilerOptions::language_version` | Option `LanguageVersion` (107) | `LanguageVersion` |
| Warnings as errors | `CompilerOptions::warnings_as_errors` | Option `WarningsAsErrors` (19) | Text |
| Enable warnings | `CompilerOptions::enable_warnings` | Option `EnableWarning` (21) | Text, a list separated by commas |
| Disable a warning | `CompilerOptions::disable_warning` | Option `DisableWarning` (22) | Text, one warning |
| Optimization level | `CompilerOptions::optimization` | Option `Optimization` (46) | `OptimizationLevel` |
| Debug information level | `CompilerOptions::debug_info` | Option `DebugInformation` (44) | `DebugInfoLevel` |
| Floating-point mode | `CompilerOptions::floating_point_mode` | Option `FloatingPointMode` (43) | `FloatingPointMode` |
| Line directive mode | `CompilerOptions::line_directive_mode` | Option `LineDirectiveMode` (45) | `LineDirectiveMode` |
| Vulkan entry point names | `CompilerOptions::vulkan_use_entry_point_name` | Option `VulkanUseEntryPointName` (52) | `Toggle` |
| Emit SPIR-V directly | `CompilerOptions::emit_spirv_directly` | Option `EmitSpirvDirectly` (58) | `Toggle` |
| Skip SPIR-V validation | `CompilerOptions::skip_spirv_validation` | Option `SkipSPIRVValidation` (29) | `Toggle` |
| Scalar layout for GLSL buffers | `CompilerOptions::glsl_force_scalar_layout` | Option `GLSLForceScalarLayout` (55) | `Toggle` |
| DirectX layout | `CompilerOptions::force_dx_layout` | Option `ForceDXLayout` (117) | `Toggle` |
| C layout | `CompilerOptions::force_c_layout` | Option `ForceCLayout` (129) | `Toggle` |
| Preserve parameters | `CompilerOptions::preserve_parameters` | Option `PreserveParameters` (38) | `Toggle` |
| Arguments of a downstream compiler | `CompilerOptions::downstream_args` | Option `DownstreamArgs` (63) | The name of the compiler, and the arguments as text with a newline after each (SLC-43) |

SLC-43. `CompilerOptions::downstream_args(self, compiler: impl Into<String>, args: impl IntoIterator<Item = impl AsRef<str>>) -> Self` MUST add an entry of the option `DownstreamArgs` of kind `String`, with the name of the downstream compiler as its first value and the arguments as its second, each argument followed by a newline. Slang splits that value into one argument per line (`CommandLineArgs::deserialize` in `source/compiler-core/slang-command-line-args.cpp`), and its own `CommandLineArgs::serialize` writes this form, which keeps an empty argument. The call that takes the options MUST fail with the kind `InvalidArgument` when an argument holds a newline, at the point where it reports a NUL byte (SLC-15). `slang-rhi` passes the directory of the OptiX headers to NVRTC through the setter (RHI-44 of `docs/design/slang-rhi.md`), and a typed setter keeps that call free of the unsafe `set_string` of Section 7.3.

The documentation of the setter states that Slang passes the arguments to the named compiler, such as `nvrtc`, on each generation of code that runs it, and that the crate does not check whether the downstream compiler accepts them.

The value kind of each option in this table is the one that the user guide documents. The exceptions are `LanguageVersion` and `PreserveParameters`, which the guide does not list and whose kinds the header states and the implementation reads (Section 3.7). The crate encodes the value of an enumeration as its raw enumerator, converted from `u32` to `i32` without a change of its bits, which matches Slang's conversion to `int`, and a `Toggle` as 1 or 0.

The documentation of some setters states how Slang reads them (Section 3.7):

- The text of the three warning options is passed to Slang unchanged, in the form that Section 3.7 states, which the documentation of each setter gives.
- `emit_spirv_directly(Toggle::Off)` selects SPIR-V through GLSL and glslang, which is not Slang's default. So the setter's documentation says to leave the option unset for the default.
- `use_up_to_date_binary_module` is a setter of `SessionBuilder` only, because Slang reads the option only from the session's options. The same option on a target or in `link_with_options` would have no effect.
- `skip_spirv_validation(Toggle::On)` turns off a validation that the recorded Slang runs only when `SLANG_RUN_SPIRV_VALIDATION` is `1`, and the setter's documentation says so.

When a setting has both a field and an option, the builders set the field for the settings that have a method of their own, and `CompilerOptions` holds the option. These settings are the target format, the profile, the default matrix layout, the search paths, and the preprocessor macros. Section 7.1 states the resulting order of precedence.

Slang takes four settings of each target from fields of `TargetDesc`, and a field can overwrite what the target inherits from the session (Section 3.7). The crate has no method that sets those fields, so `SessionBuilder::build` fills them from the options:

SLC-31. `SessionBuilder::build` MUST fill four settings of each target descriptor from the options. They are the fields `floatingPointMode`, `lineDirectiveMode`, and `forceGLSLScalarBufferLayout` of `TargetDesc`, and the bit `SLANG_TARGET_FLAG_GENERATE_SPIRV_DIRECTLY` of its field `flags`.

The builder takes them from the effective values of the options `FloatingPointMode`, `LineDirectiveMode`, and `GLSLForceScalarLayout` and of the method of generating SPIR-V. Without this, the default flags of a target would overwrite the method of generating SPIR-V that the session's options set, and `emit_spirv_directly(Toggle::Off)` on the session would compile and do nothing (Section 3.7).

The recorded Slang keeps the session's values of the other three settings when their fields hold the defaults, so filling these three fields is redundant there. It is also harmless, because each field holds the value that the target would inherit. An older Slang overwrites the session's values with the fields and needs them filled.

The effective value is the value in the target's options when they set the option, otherwise the value in the session's options, and otherwise the default that the generated `TargetDesc::default` holds. The builder MUST read each value exactly as Slang reads it, because a field that disagreed with an entry would make the result depend on which of the two Slang applied last:

- For the three modes, that is the first integer of the first entry of the option, which is 0 for an entry of kind `String`.
- For the method of generating SPIR-V, it is a replay of how Slang loads the entries of `EmitSpirvDirectly`, `EmitSpirvViaGLSL`, and `EmitSpirvMethod`. The bit is cleared exactly when the effective method is `SLANG_EMIT_SPIRV_VIA_GLSL`, and the flags are the default otherwise.

The builder still passes every entry to Slang unchanged. When a target sets one of the four options, its entry and the field hold the same value, and Slang applies the entry last. When only the session sets it, the field carries the session's value to the target, and the entry that the target inherits holds the same value.

A cleared bit leaves the inherited method `SLANG_EMIT_SPIRV_VIA_GLSL` in place. A set bit selects the direct method, which matches every effective method other than `SLANG_EMIT_SPIRV_VIA_GLSL` (Section 3.7). An entry of the target wins over one of the session both in the field and in Slang's application of the entries.

The documentation of the four setters and of `SessionBuilder::options` states that each setting applies in the options of the session and of a target, and that the target's value wins.

This table states, for each option of `CompilerOptions` of the table above, whether it takes effect when it is set in the options of the session, of a target, or of `link_with_options`, as a reading of the implementation of the recorded commit shows.

Every path in the last column is under `source/slang/` (implementation). Where the column `link_with_options` says "as the tests observed", the `ffi` tests observe the effect, and Section 3.7 records it. In every case, options that `link_with_options` adds to an object after code or metadata was generated from it for a target have no effect on that target (Section 3.7).

| Option | Session | Target | `link_with_options` | Where the recorded Slang reads it |
| --- | --- | --- | --- | --- |
| `LanguageVersion` | Yes, when it parses and checks source | No, so `build` rejects it (SLC-6) | No, because checking reads the session's options | `slang-session.cpp:93`, `:1083`, `slang-check-shader.cpp:1791`, `slang-compile-request.cpp:60-64` |
| `WarningsAsErrors` | Yes, at a load, a composition, a link, and a code generation | No, so `build` rejects it (SLC-6) | Yes, at a link and a code generation | `slang-compiler-options.cpp:613-660`, called at `slang-session.cpp:205`, `:250`, `:443`, `:894`, and `slang-linkable.cpp:255-256` |
| `EnableWarning` | As `WarningsAsErrors` | No, so `build` rejects it (SLC-6) | As `WarningsAsErrors` | As `WarningsAsErrors` |
| `DisableWarning` | As `WarningsAsErrors` | No, so `build` rejects it (SLC-6) | As `WarningsAsErrors` | As `WarningsAsErrors` |
| `Optimization` | Yes, through the target's copy of the session's options | Yes | Yes | `slang-target.cpp:32`, `slang-code-gen.cpp:796`, `slang-emit.cpp:3532` |
| `DebugInformation` | Yes, when it lowers to IR and when it generates code | Yes, when it generates code, and `createSession` raises the session's level to the highest level of its targets | No, as the tests observed: the SPIR-V imports no debug information | `slang-lower-to-ir.cpp:15742`, `slang-global-session.cpp:874-881`, `slang-emit.cpp:1085` |
| `FloatingPointMode` | Yes, as an inherited option and through the field that SLC-31 fills | Yes | Yes | `slang-session.cpp:294-297` of the recorded commit, `slang-code-gen.cpp:835` |
| `LineDirectiveMode` | As `FloatingPointMode` | Yes | Yes | `slang-session.cpp:301-304` of the recorded commit, `slang-emit.cpp:2902` |
| `VulkanUseEntryPointName` | Yes | Yes | No, as the tests observed: the entry point stays `main` | `slang-code-gen.cpp:349`, `slang-hlsl-to-vulkan-layout-options.cpp:60` |
| `EmitSpirvDirectly` | Yes, through the flag that SLC-31 sets | Yes | Yes, when it generates code | `slang-compiler-options.cpp:26-41`, `:506-517`, `slang-code-gen.cpp:1170` |
| `SkipSPIRVValidation` | Yes | Yes | Yes | `slang-code-gen.cpp:1394`, `slang-emit.cpp:3416` |
| `GLSLForceScalarLayout` | As `FloatingPointMode` | Yes | In the generated code only, as the tests observed: the SPIR-V equals that of the option on the session, but the layout that reflection reports for the linked program keeps the default offsets | `slang-session.cpp:305-306` of the recorded commit, `slang-type-layout.cpp:2062`, `slang-parameter-binding.cpp:2984` |
| `ForceDXLayout` | Yes | Yes | In the generated code only, as for `GLSLForceScalarLayout` | `slang-type-layout.cpp:2066`, `slang-parameter-binding.cpp:2984` |
| `ForceCLayout` | Yes | Yes | In the generated code only, as for `GLSLForceScalarLayout` | `slang-type-layout.cpp:2064` |
| `PreserveParameters` | Yes | Partly: the link of IR reads only the session's options, and code generation reads the target's. The tests observed the same SPIR-V as on the session | Yes, as the tests observed: the SPIR-V equals that of the option on the session | `slang-ir-link.cpp:2341`, `slang-emit.cpp:1482`, `slang-emit-spirv.cpp:12203` |

Two rules follow from the table. A session-level setting of the four options that Slang takes from fields of `TargetDesc` reaches every target, that of the method of generating SPIR-V only through SLC-31. A target-level setting of the four options that the recorded Slang reads only from the session is an error of `build` (SLC-6).

The documentation of the four rejected setters states the rejection. The documentation of `glsl_force_scalar_layout`, `force_dx_layout`, `force_c_layout`, and `preserve_parameters` states from which options the recorded Slang reads them.

The three layout options change only the generated code when they are set in `link_with_options`, so the code then places data where the reflected layout does not. `VulkanUseEntryPointName` and `DebugInformation` have no effect there, as the table shows.

The documentation of `ComponentType::link_with_options` states this and says that options added after code generation for a target have no effect on it. It says to set the layout options on the session or on a target when a program fills buffers from the reflected layout. The documentation of the setters of these options points there.

### 7.3. The Raw Option Escape

SLC-16. `CompilerOptions` MUST offer the raw setters `set_int(self, name: OptionName, value0: i32, value1: i32) -> Self` and `set_string(self, name: OptionName, value0: impl Into<String>, value1: impl Into<String>) -> Self` as `unsafe fn`, whose `# Safety` section requires that the values are ones that Slang accepts for that option and of the kind that it reads. They MUST pass a non-null string for every string field, because Slang stores any value without validation (Section 3.7).

A value outside what Slang expects, such as an out-of-range target number, can reach an unchecked index or a null string inside Slang, which is undefined behaviour that the crate cannot rule out.

Both raw setters add their entry after the entries that the list holds (Section 7.1). `set_int` adds an entry of kind `Int`, whose two string fields point to a static empty C string.

`set_string` adds an entry of kind `String`. A caller passes `""` as `value1` for an option that reads one string, because an `Option` of a generic parameter would need a type annotation for `None`. A NUL byte in a value is reported by the call that takes the options.

The `# Safety` section of `set_int` requires that Slang reads the option as integers, and that of `set_string` that Slang reads it as strings, and both require that the values are ones that Slang accepts for that option. The example of `set_int` sets `ValidateUniformity`, whose value kind Section 3.7 establishes from the implementation. The caller is also responsible for where Slang reads a raw option (Section 6.4).

`OptionName` is a `Copy` newtype with `PartialEq`, `Eq`, and `Hash`, whose constructor `OptionName::new(CompilerOptionName) -> Result<OptionName>` takes the generated type of `slang-compiler-sys` and accepts a value from 0 to below the sentinel `CountOf` of the header of the recorded Slang, except 79, 111, and 159, and rejects any other with kind `InvalidArgument` and the operation `CreateOptionName`. An option name past the sentinel names no option of the recorded Slang, and the three excepted values name no option that an option set holds (Section 3.7). `OptionName::as_raw` returns the checked name.

`OptionName` also implements `TryFrom<i32>` with the error type `Error`, for a number that comes from elsewhere. The conversion calls `OptionName::new`, as TYPE-1 requires of a validated newtype. It implements no `FromStr`, because an option name has no text form.

A user takes the name from the generated constants of `CompilerOptionName`, which the re-export `slang_compiler_sys` reaches, or the number from Slang's documentation. The typed setters do not go through the raw setters' safety contract, because each of their values comes from an enumeration that the crate maps from the header of the recorded Slang.

The raw setters are `unsafe` although the alternative, safe setters, would be more convenient, because the soundness of a wrong value depends on how Slang reads each option, which is not documented for most options. UNS-3 of the coding standard requires a wrapper that cannot guarantee a requirement to be an `unsafe fn` with a `# Safety` section, and Hard Rule 7 of `AGENTS.md` requires the sounder choice. Section 15, CA-4, records the undetermined value kinds.

### 7.4. Options Left Out

The crate types no option whose value kind neither the header nor the user guide states, and the raw setters reach them. Examples are the Vulkan binding shifts, the CPU and LLVM options, coverage tracing, and the downstream compiler options.

Neither of those sources states the value kind of `AllowGLSL` or `ValidateUniformity` either. Section 3.7 establishes both from the implementation of the recorded commit, and the documentation of `GlobalSessionBuilder::glsl` and of `set_int` relies on that. Neither has a typed setter.

SLC-30. A user SHOULD NOT set through the raw setters an option that makes Slang write files or print outside the diagnostics channel, which are every option whose name starts with `Dump` or `Report`, `PreprocessorOutput`, and `OutputIncludes`, because the crate cannot return that output. That output is lost or goes to files and streams that the application did not choose.

A user SHOULD NOT set through the raw setters an option that serves only Slang's command line or its own build. Those options are the command-line options, the options for building the core module, and the reproduction options, and Slang documents no effect of them on the library API. A program that sets them depends on behaviour that a later Slang can change without notice.

The documentation of `CompilerOptions` lists these groups.

## 8. File System and Search Paths

A session takes no custom file system. Every session reads files through the operating system's file system (Section 8.2). A user who needs a custom file system reaches Slang's file system interface through `slang-compiler-sys`.

The custom file system is deferred until a concrete need appears, such as a host that keeps shaders in a virtual file system. `slango` loads shaders from files or from one source string, and the build-time macro of `slango-macros` reads files of the crate, so neither needs one.

Sections 8.3 and 8.4 record the decisions that bind the custom file system when it is added.

This section answers Q-13 of the architecture design. Search paths and preprocessor macros are set on the session builder, and the file system is the operating system's.

A custom file system would replace how Slang loads source and included files. Neither file system is a sandbox, because Slang reads some files directly from the operating system (Section 8.6).

### 8.1. Search Paths and Macros

`SessionBuilder::search_path` adds a directory in which Slang searches for imported modules and included files, after the absolute path and the directory of the importing file, in the order of the calls (Section 3.8). A relative search path is passed to Slang unchanged and resolves against the working directory (Section 3.8). `SessionBuilder::define` defines a preprocessor macro for every module of the session.

### 8.2. Default File System

A session uses the operating system's file system behind Slang's cache (Section 3.8). A changed file is seen only by a new session.

### 8.3. The File System Trait

The custom file system is a public trait `FileSystem` at the crate root, with a setter `SessionBuilder::file_system(impl FileSystem)` that sets `SessionDesc::fileSystem`. This illustration shows the shape of the trait:

```rust
pub trait FileSystem: Send + Sync + 'static {
    fn load_file(&self, path: &str) -> std::io::Result<Option<Vec<u8>>>;
}
```

`load_file` returns `Ok(Some(bytes))` for a file, `Ok(None)` when the file does not exist, and `Err` for any other failure. The crate treats an `Err` whose kind is `std::io::ErrorKind::NotFound` like `Ok(None)`, because Slang probes many candidate names that do not exist and stops searching at any failure other than "not found" (Section 3.8). A path that is not UTF-8 is answered as not found without calling `load_file`.

The trait is meant for use as a trait object, which its documentation states, and a test compiles a `&dyn FileSystem` (API-11). It is not sealed, because users implement it. The bound `Send + Sync` lets Slang call the object from any thread on which a session call runs, and whether it can be relaxed is CQ-3 of Section 16.

This crate spawns nothing, and CONC-6 of the coding standard permits these bounds on a trait whose implementations a foreign library keeps and calls, with the reason for each bound stated here:

- `'static` is needed because Slang keeps a counted reference to the file system object for as long as the session lives, and may release it after any borrow of the user's value has ended (Section 3.3).
- `Send + Sync` stays until CA-11 is confirmed, because Slang states no threading rule for a file system (Section 3.8).

`SessionBuilder` stores the file system as a `Box<dyn FileSystem>`, a stored trait object, where API-12 prefers a generic bound for an abstraction. API-12 keeps trait objects for callbacks, and the file system is one: Slang calls it back during session calls.

A type parameter would also spread to `SessionBuilder`, `Session`, and every wrapper that holds a session. Slang calls the object only through the vtable of a Rust-implemented COM object, so a type parameter would gain no static dispatch.

Only the plain `ISlangFileSystem` is implemented, so Slang keeps its own cache in front of the user's object, while the extended interface would hand the user Slang's path identity rules (Section 3.8).

### 8.4. Rust-Implemented COM Objects

SLC-17 and SLC-18 bind the custom file system when it is added. No code implements them while it is deferred.

SLC-17. The crate MUST implement the custom file system and a Rust-owned blob as Rust-implemented COM objects that follow Section 11.5. The blob MUST answer `queryInterface` only for `ISlangUnknown` and `ISlangBlob`, with `SLANG_E_NO_INTERFACE` for every other identifier.

The file system object MUST answer a missing file with exactly `SLANG_E_NOT_FOUND` and every other failure with `SLANG_FAIL`.

A blob that answered `ISlangCastable` would receive `castAs` calls through an `ISlangBlob` vtable, which has no such entry, so Slang would call the wrong function (Section 3.8). Any other answer to a missing file ends the search for an included file and skips the remaining search paths of a module's candidate name (Section 3.8).

The Rust-owned blob holds the bytes that `load_file` returned without copying them. It represents an empty file, which `slang_createBlob` cannot (Section 3.8, CA-9).

SLC-18. Every vtable function of a Rust-implemented COM object that calls user code MUST catch a panic, return `SLANG_FAIL`, and record the panic as text in state that the session shares, without keeping the panic payload. The session MUST then fail the call during which the panic happened, and every later call of the session and of the objects that hold it that returns a `Result`, with an error of kind `FileSystem`. The change that adds the custom file system adds that kind to `ErrorKind`, and a first row to the mapping of SLC-11 that maps a file system error or panic recorded during the call to it (Section 6.9).

A panic that unwinds into C++ is undefined behaviour or an abort (FFI-7), and Slang can leave its state inconsistent after a failure in the middle of a load.

An `io::Error` that `load_file` returned is recorded the same way and becomes the `source()` of the error when the session call fails, but it does not poison the session. The payload of a panic is not kept, because its type, `Box<dyn Any + Send>`, is not `Sync`, and an `Error` that held it could not be `Sync` (SLC-10).

The text of a panic is the message of a `&str` or `String` payload, or a fixed text for any other payload. The crate drops the payload inside a second `catch_unwind` and leaks a payload that the second one returns, so a panic in a payload's destructor does not leave the vtable function either.

`release` drops the user's object when the count reaches zero, without catching a panic from its destructor. Such a panic aborts the process at the boundary, which FFI-7 accepts where no result code can report the failure. The crate documentation states that `catch_unwind` does nothing when the application builds with `panic = "abort"` (FFI-7).

The vtable functions of the Rust-implemented COM objects are defined `extern "system"`, a non-unwinding ABI. A Rust panic that reaches the boundary then aborts the process instead of unwinding into the C++ frames of Slang, where a `catch (...)` could meet it and Rust gives no guarantee about the outcome (FFI-7).

The generated vtable structs declare their entries `extern "system-unwind"` (SCS-10 of the sys design), and a function of another ABI does not coerce to the type of the field. So the crate stores each function in its field through a conversion of the function pointer to the type of the field.

The documentation of the type `fn` in [RUST-STD] states that this is ABI-compatible when the caller's ABI is `"system-unwind"` and the callee's is `"system"`. On every target that the bindings allow, which are all 64-bit (Section 6 of the sys design), `"system"`, `"C"`, and their unwinding forms are the same calling convention.

Defining the functions `extern "system-unwind"` instead is rejected, because a panic, such as from the user's destructor that `release` runs, would then unwind into Slang. The fake of Section 13.4 follows the same rule.

### 8.5. Hot Reload

A module is loaded once per session and stays loaded until the session is released (Section 3.4). To pick up a changed file, a user creates a new session from the same global session and loads the module again, which avoids loading the core module again (Section 3.2). This is fast enough to do on every change of a source file (Section 3.2).

### 8.6. What Slang Reads Outside the File System

A custom file system would not be a sandbox. Slang does these things outside any file system that a session holds (Sections 3.2 and 3.8):

- It finds standard modules by checking the real file system next to its library.
- It canonicalizes a path through the operating system when a real file exists there.
- It reads the files of some options directly.
- It loads downstream compilers as shared libraries, and runs programs found on `PATH`.

Section 17 treats this as part of the threat model.

## 9. Reflection

### 9.1. Handles and Lifetimes

SLC-19. Every reflection handle MUST be a `Copy` value that holds a non-null pointer and carries one lifetime that borrows the wrapper it was obtained from. It MUST be neither `Send` nor `Sync`, and MUST hold the identity of its session for the check of SLC-7.

A handle is not counted and stays valid only while the component type and the session that own its target live (Section 3.9). A lifetime is the only way to make the compiler enforce that at no run-time cost (OWN-3, OWN-4).

The handle types are `ProgramLayout`, `EntryPointLayout`, `VariableLayout`, `TypeLayout`, `Variable`, `Type`, `Function`, `Generic`, `Decl`, and `Attribute`, in the module `reflection`. They drop the `Reflection` suffix of Slang's C++ wrapper classes and otherwise keep Slang's names (API-3). The records `BindingRange`, `DescriptorSet`, and `DescriptorRange` are `Copy` values that hold a `TypeLayout` and a position, and each of their methods wraps one function of Section 9.3, so SLC-19 covers them as well.

Each handle and record borrows the session field of the wrapper whose `layout`, `function`, or `decl` returned it, which keeps every owner of Section 3.9 alive, and a handle reached from another carries the same lifetime. `compile_fail` doctests show that a handle cannot outlive its wrapper (Section 13.5).

The safe source of a `Type` is `ProgramLayout::find_type_by_name`, together with every type that a layout reaches, so a program gets the types that `specialize` and `type_conformance` take from the layout of a module. `Type::from_raw(raw, session)` stays as the raw escape for a type that a function the crate does not wrap returned (SLC-4), and its lifetime borrows the session, which keeps the syntax trees of the type alive (Sections 3.3 and 3.9).

Owned reflection handles that each hold a session are rejected, because a program makes thousands of queries and each would cost two count changes. An eager snapshot as the only API is rejected, because it loses the lazy queries, such as finding a type by name. `slango` keeps its own owned snapshot of a layout (Section 7.1 of `docs/design/slango.md`).

`Type`, `Function`, `Variable`, `Generic`, and `Decl` implement `PartialEq`, `Eq`, and `Hash` by the pointer, because within one session Slang returns one pointer for one declaration and for one specialization. `ffi` tests establish this for handles from a module, an importing module, a linked program, a second target, and an alias, and for a specialization built by two routes.

The equality has two limits, which the documentation of the handles states. The handle of an overloaded name differs between two layouts, while its overloads are equal. Two sessions of one global session share the types of the core module, so equal handles do not show that both come from one session, and a program does not compare handles of two sessions.

### 9.2. Names of Methods

Each method of a handle wraps one C function of Section 9.3, except the six methods of `Type` for descriptor handles and `TypeLayout::hides_contents`, all at the end of Section 9.6, which combine several. A method that wraps one function has the name of the matching method of Slang's C++ wrapper class in snake case, without the prefix `get` (API-1, API-3), such as `global_params_var_layout` for `getGlobalParamsVarLayout`. The method that returns a type is `ty`, because `type` is a keyword.

A method returns the plain value, or an `Option` where Slang can return null (SLC-20). It returns a `Result` where the crate converts the value fallibly: an enumeration (SLC-14), a string (Section 6.11), or a number of a Slang type that does not always fit the crate's type (SLC-12). A lookup by name returns a `Result` of an `Option` of the handle, because the name passes to Slang as a `CString` (SLC-15) and Slang returns null for a name that it does not find.

A pair of count and by-index functions becomes one method that reads the count and returns a named iterator whose items are the handle (API-2). These iterators follow these rules:

- The counts that most of them read are unsigned integers of at most 64 bits, which fit in `usize` on every target that the bindings allow, so creating them cannot fail. A pair whose count is signed, such as `getBindingRangeCount`, returns a `Result` of the iterator (SLC-12).
- Each call of `next` passes a position below the count (SLC-20), and a position at which Slang returns null yields no item. So the iterator implements `FusedIterator` and `DoubleEndedIterator`, reports the count as the upper bound of `size_hint`, and does not implement `ExactSizeIterator`, which would not hold (API-2).
- On a layout handle, the iterator over layouts carries the suffix `_layouts`, so that it differs from the iterator over the matching non-layout items. `ProgramLayout::entry_point_layouts` returns `EntryPointLayouts`, `ProgramLayout::parameter_layouts` and `EntryPointLayout::parameter_layouts` return `ParameterLayouts`, and `TypeLayout::field_layouts` returns `FieldLayouts`. `Type::fields` returns `Fields`, and `Function::parameters` returns `Parameters`.
- A position that a method returns, such as `TypeLayout::find_field_index_by_name`, has an accessor that takes it. `TypeLayout::field_layout(self, position: usize) -> Result<Option<VariableLayout<'a>>>` returns the field at a position, because `FieldLayouts` skips a position at which Slang returns null, so its `nth` need not be the field at that position. It checks the position against the field count, and that it fits `u32`, before the call, with the error of kind `InvalidArgument` of `field_binding_range_offset`, and returns `None` when Slang returns null. The accessor and the iterator share one private `unsafe fn` that makes the call, whose `# Safety` section requires a position below Slang's count.

`TypeLayout::binding_ranges`, `TypeLayout::descriptor_sets`, and `DescriptorSet::descriptor_ranges` return a `Result` of the iterators `BindingRanges`, `DescriptorSets`, and `DescriptorRanges`, whose items are the records of Section 9.1. A record never skips a position, so these three iterators also implement `ExactSizeIterator`.

`TypeLayout::categories` yields `Result<ParameterCategory>`, and `Variable::user_attributes` returns `UserAttributes`. `Attribute` offers `argument_count` and methods that take a position, because each function of an argument needs the position, and each checks the position against the count.

The binding accessors return the types of SLC-12 and SLC-13:

- `VariableLayout::binding_space` returns `Option<BindingSpace>`.
- `VariableLayout::binding_index(self, category: ParameterCategory)` returns `Option<BindingIndex>`, which is `None` only for a size sentinel of Slang. Like `offset`, it gives 0 for a variable that uses nothing of the category, and for `ParameterCategory::Uniform` the number is an offset in bytes.
- `DescriptorSet::space_offset` returns `Result<BindingSpace>`.
- `DescriptorRange::index_offset` returns `Result<Option<BindingIndex>>`.
- `TypeLayout::explicit_counter_binding_range_offset` returns `Result<Option<usize>>`, with `None` for the 0 that Slang returns for a layout without a counter. A counter range never sits at position 0, because the range of the buffer itself comes first, so 0 never names a counter.

A negative value that is not a sentinel is `Internal`. `VariableLayout::offset` returns `LayoutUnits`, as SLC-12 requires for every offset. For a binding category, that offset is a binding number, which `binding_index` returns as the `BindingIndex` that `Metadata::is_parameter_location_used` takes (TYPE-8).

The crate does not wrap `spReflection_getGlobalConstantBufferBinding`, because the recorded Slang returns a wrong number for it on SPIR-V (KB-7 of Section 3.12), and a method that exposed the number could not be removed after a full release. It wraps the size of that buffer as `ProgramLayout::global_constant_buffer_size`.

### 9.3. First-Version Subset

This table lists the C functions that the crate wraps, by family. They are enough to print the parameters of a program with their bindings and to drive the parameter binding of compute kernels in `slango`.

| Handle | Family | Functions wrapped |
| --- | --- | --- |
| `ProgramLayout` | `spReflection_` | `getEntryPointCount`, `getEntryPointByIndex`, `findEntryPointByName`, `getGlobalParamsVarLayout`, `GetParameterCount`, `GetParameterByIndex`, `FindTypeByName`, `GetTypeLayout` with Slang's default layout rules and a type of the same session, `ToJson`, `getGlobalConstantBufferSize` |
| `EntryPointLayout` | `spReflectionEntryPoint_` | `getName`, `getNameOverride`, `getStage`, `getComputeThreadGroupSize`, `getVarLayout`, `getResultVarLayout`, `getParameterCount`, `getParameterByIndex`, `getFunction`, `hasDefaultConstantBuffer` |
| `VariableLayout` | `spReflectionVariableLayout_` | `GetVariable`, `GetTypeLayout`, `GetOffset`, `GetSpace`, `GetSemanticName`, `GetSemanticIndex`, `getStage` |
| `Variable` | `spReflectionVariable_` | `GetName`, `GetType`, `GetUserAttributeCount`, `GetUserAttribute`, `FindUserAttributeByName` |
| `TypeLayout` | `spReflectionTypeLayout_` | `GetType`, `getKind`, `GetSize`, `GetStride`, `getAlignment`, `GetFieldCount`, `GetFieldByIndex`, `findFieldIndexByName`, `GetElementTypeLayout`, `GetElementStride`, `GetElementVarLayout`, `getContainerVarLayout`, `GetParameterCategory`, `GetCategoryCount`, `GetCategoryByIndex`, `GetMatrixLayoutMode`, and the 18 functions of binding ranges and descriptor sets that the list below this table names |
| `Type` | `spReflectionType_` | `GetKind`, `GetName`, `GetFullName`, `GetScalarType`, `GetRowCount`, `GetColumnCount`, `GetFieldCount`, `GetFieldByIndex`, `GetElementType`, `GetElementCount`, `GetResourceShape`, `GetResourceAccess`, `GetResourceResultType` |
| `Function` | `spReflectionFunction_` | `GetName`, `GetParameterCount`, `GetParameter`, and `GetResultType`, as `return_type` after the C++ method `getReturnType` |
| `Attribute` | `spReflectionUserAttribute_` | All six functions |

The additions of Section 9.6 wrap these functions as well:

| Handle | Family | Functions wrapped |
| --- | --- | --- |
| `ProgramLayout` | `spReflection_` | `FindFunctionByName`, `FindFunctionByNameInType` |
| `Function` | `spReflectionFunction_` | `GetUserAttributeCount`, `GetUserAttribute`, `FindUserAttributeByName`, `FindModifier`, `GetGenericContainer`, `applySpecializations`, `specializeWithArgTypes`, `isOverloaded`, `getOverloadCount`, `getOverload`, `asDecl` |
| `Decl` | `spReflectionDecl_` | `getParent`, `getKind` |
| `Variable` | `spReflectionVariable_` | `FindModifier` |
| `Type` | `spReflectionType_` | `GetGenericContainer`, `applySpecializations` |
| `Generic` | `spReflectionGeneric_` | `GetName`, `GetTypeParameterCount`, `GetTypeParameter`, `GetValueParameterCount`, `GetValueParameter`, `GetTypeParameterConstraintCount`, `GetTypeParameterConstraintType`, `GetInnerKind`, `GetOuterGenericContainer`, `GetConcreteType`, `GetConcreteIntVal`, `applySpecializations` |

The bindings of the recorded Slang have 20 functions named `spReflectionTypeLayout_` whose names contain `BindingRange` or `DescriptorSet`. The crate wraps these 18 of them:

- `getBindingRangeCount`, `getBindingRangeType`, `isBindingRangeSpecializable`, `getBindingRangeBindingCount`, `getBindingRangeLeafTypeLayout`, `getBindingRangeLeafVariable`, `getFieldBindingRangeOffset`, `getExplicitCounterBindingRangeOffset`, `getBindingRangeDescriptorSetIndex`, `getBindingRangeFirstDescriptorRangeIndex`, and `getBindingRangeDescriptorRangeCount`, for binding ranges.
- `getDescriptorSetCount`, `getDescriptorSetSpaceOffset`, `getDescriptorSetDescriptorRangeCount`, `getDescriptorSetDescriptorRangeIndexOffset`, `getDescriptorSetDescriptorRangeDescriptorCount`, `getDescriptorSetDescriptorRangeType`, and `getDescriptorSetDescriptorRangeCategory`, for descriptor sets.

The other two, `getBindingRangeImageFormat` and `getSubObjectRangeBindingRangeIndex`, are left out (Section 9.5).

Two functions of the subset take a pointer besides the handle (Section 3.9). For the global session of `spReflectionVariable_FindUserAttributeByName`, the crate passes the global session that the handle's wrapper holds through its session (Section 5.2). For the compile request of `spReflection_ToJson`, the crate passes null, which Slang accepts.

### 9.4. Rules for Every Reflection Call

SLC-20. Every reflection method MUST check an index argument against the matching count before the call, and MUST return `None` or an error of kind `InvalidArgument` when it is out of range. It MUST check every returned pointer for null and turn null into `None` or an error, and MUST NOT pass null to a reflection function.

Several functions index without a check or dereference without a null check (Section 3.6). An unchecked index or a null argument is undefined behaviour inside Slang (FFI-6, TYPE-9).

`ProgramLayout::to_json` and `Type::full_name` return an owned `String` copied from the blob that Slang returns.

### 9.5. Left Out of Reflection

The crate leaves out the type parameter family, the functions of the declaration family other than those of SLC-44, `spReflectionGeneric_asDecl` and `GetInnerDecl`, the specialization helpers `specializeType` and `specializeGeneric`, `spReflection_TryResolveOverloadedFunction`, `FindVarByNameInType`, the user attributes and the generic container of a variable other than its modifiers, pending-data layouts, sub-object ranges, `isSubType`, hashed strings, the deprecated default values of a variable, and the image format of a variable layout and of a binding range. `VariableReflection::getDefaultValueBlob` and `spReflection_GetSession` are absent from the generated bindings of `slang-compiler-sys`, so they are unreachable from Rust. A user reaches the other functions through `as_raw` on a handle and the functions of `slang-compiler-sys` (Section 5.4).

### 9.6. Functions, Modifiers, Generics, and Specialization

This section designs the additive reflection of milestone M9, in SLC-44 that of M16, and at its end that of M21. Each addition is a new method, a new handle, or a new enumeration, and every rule of Sections 9.1 to 9.4 applies to it. Every new handle and iterator is neither `Send` nor `Sync` (SLC-21), and every new enumeration and record is `Send` and `Sync` with its assertion test (SLC-22).

SLC-35. `ProgramLayout` MUST offer `find_function_by_name(self, name: &str) -> Result<Option<Function<'a>>>` and `find_function_by_name_in_type(self, ty: Type<'a>, name: &str) -> Result<Option<Function<'a>>>`, which pass the name as a `CString` (SLC-15), check that `ty` belongs to the session of the layout (SLC-7), and return `None` for null. `Function` MUST offer `is_overloaded(self) -> bool` and `overloads(self) -> Overloads<'a>`, an iterator of `Function<'a>` over `getOverloadCount` and `getOverload` with the properties of Section 9.2.

A name that several functions share returns one handle that stands for the set (Section 3.9), so a caller that finds a function by name needs the overloads to choose one, or `specialize_with_arg_types` to let Slang choose. The names of the methods follow Section 9.2.

SLC-36. `Function` MUST offer `user_attributes(self) -> UserAttributes<'a>` and `find_user_attribute_by_name(self, name: &str) -> Result<Option<Attribute<'a>>>`, which passes the global session that the handle's wrapper holds, as `Variable::find_user_attribute_by_name` does (Section 9.3). `Function` and `Variable` MUST offer `has_modifier(self, modifier: ModifierId) -> bool`, which calls `FindModifier` with the raw value of `modifier` and returns whether the result is non-null.

`UserAttributes` keeps its public name, and its private fields record whether it reads the attributes of a variable or of a function, which changes nothing that a caller of the published type sees. `Modifier` has no methods, so a handle of it would carry nothing but its presence (Section 3.9). The method therefore returns `bool` and is named `has_modifier`, which departs from the naming rule of Section 9.2 for that reason.

`reflection::ModifierId` is a `#[non_exhaustive]` enumeration with the variants `Shared`, `NoDiff`, `Static`, `Const`, `Export`, `Extern`, `Differentiable`, `Mutating`, `In`, `Out`, and `InOut`, which mirrors `SlangModifierID` (Section 3.9) and which a user only passes in, converted under SLC-14. It keeps Slang's name with the Rust case of `ID` (API-3).

SLC-37. `reflection::Generic<'a>` MUST be a handle of SLC-19 over `GenericReflection`, which `Function::generic_container`, `Type::generic_container`, and `Generic::outer_generic_container` return as `Option<Generic<'a>>`. It MUST offer these methods:

- `name(self) -> Result<Option<&'a str>>`, as Section 6.11 reads a name.
- `type_parameters(self) -> TypeParameters<'a>` and `value_parameters(self) -> ValueParameters<'a>`, iterators of `Variable<'a>` with the properties of Section 9.2.
- `type_parameter_constraints(self, parameter: Variable<'a>) -> Result<TypeParameterConstraints<'a>>`, an iterator of `Type<'a>`, which fails with the kind `InvalidArgument` unless `parameter` is one of the type parameters of this generic, by pointer.
- `inner_kind(self) -> Result<DeclKind>`, where `reflection::DeclKind` mirrors `SlangDeclKind` under SLC-14 with the variants `Unsupported`, `Struct`, `Func`, `Module`, `Generic`, `Variable`, `Namespace`, and `Enum`. `Decl::kind` returns it as well (SLC-44).
- `concrete_type(self, parameter: Variable<'a>) -> Result<Option<Type<'a>>>` and `concrete_int_val(self, parameter: Variable<'a>) -> Result<i64>`, which check `parameter` as `type_parameter_constraints` does, against the type parameters for the first and the value parameters for the second.
- `apply_specializations(self, generic: Generic<'a>) -> Result<Option<Generic<'a>>>`.

`Function::apply_specializations(self, generic: Generic<'a>) -> Result<Option<Function<'a>>>` and `Type::apply_specializations(self, generic: Generic<'a>) -> Result<Option<Type<'a>>>` MUST also exist. Every method that takes a `Generic`, a `Variable`, or a `Type` checks that it belongs to the session of the receiver (SLC-7).

Each `apply_specializations` returns `None` when Slang returns null, and fails with the kind `InvalidArgument` for a generic of another session, which an `Option` cannot report. Without that check, Slang would substitute declaration references of another session into this session.

The functions that take a parameter treat it as a parameter of the generic without a check (Section 3.9), so the crate checks the parameter by pointer against the lists of the generic, which is a check of an argument that a safe interface needs (Section 1.6). Slang returns the same pointer for a parameter on every call (Section 3.9), so the check accepts every parameter of the generic and rejects every other variable.

A parameter of an enclosing generic is not a parameter of an inner generic, so `concrete_type` of the inner generic fails for it with the kind `InvalidArgument`. A caller reads such a parameter through `outer_generic_container`.

The crate leaves out `asDecl` and `getInnerDecl` of a generic (Section 9.5), so `inner_kind` gives the kind alone.

SLC-38. `Function::specialize_with_arg_types(self, argument_types: &[Type<'a>]) -> Result<Option<Function<'a>>>` MUST check that every type belongs to the session of the function (SLC-7), convert the length to `SlangInt` with `try_from` (SLC-12), pass an array of the raw pointers that lives until the call returns, and return `None` when Slang returns null.

This is the specialization with argument types of M9: it resolves an overloaded or generic function for the types of a call, which the generated kernels of M16 need (Section 15.19 of the architecture design). The specialization of a component type with types and expressions stays `ComponentType::specialize` (Section 6.6).

SLC-44. `reflection::Decl<'a>` MUST be a handle of SLC-19 over `DeclReflection`, so that a caller can find which module declares a function, which no other handle shows. It MUST have these sources and methods:

- `Function::decl(self) -> Option<Decl<'a>>`, which is `None` for a handle that stands for several overloads.
- `Module::decl(&self) -> Option<Decl<'_>>`, the declaration of the module.
- `Decl::parent(self) -> Option<Decl<'a>>`, the declaration around this one, which is `None` for a module.
- `Decl::kind(self) -> Result<DeclKind>`, converted under SLC-14.
- `Decl::as_raw(&self) -> NonNull<SlangReflectionDecl>`, the raw escape function that every handle has (Section 5.4).
- `PartialEq`, `Eq`, and `Hash` by the pointer (Section 9.1), because the pointer is the identity of a declaration (Section 3.9).

A caller follows `parent` to its end and compares the result with `Module::decl`. `slango` finds the functions of a module in this way (SLO-67 of `docs/design/slango.md`).

`Function::decl` and `Module::decl` are not named `as_decl` after Slang's `asDecl`, because a Rust method with the prefix `as_` borrows its receiver, and the methods of a handle take it by value. The names and the children of a declaration stay left out (Section 9.5), because the name of a module does not identify it (Section 3.9).

Section 3.9 records what Slang does for the additions where neither the header nor the user guide states it. The documentation of `concrete_int_val` states that a result of 0 does not tell whether the parameter is filled in.

`overloads` yields nothing for a handle that is not overloaded, because Slang returns null at its one position, and its documentation states this. The tests do not pass the names of KB-3 of Section 3.12 to `findFunctionByName`, because the crate does not search for defects of Slang (Section 1.6). A defect that a test meets goes into Section 3.12.

`Type` also has six methods that combine calls of Slang, so that `slang-rhi` and `slango` recognize the same descriptor handles:

- `is_descriptor_handle` tells whether the type is the generic structure `DescriptorHandle` of the core module.
- `first_type_argument` returns the first type argument of a type whose declaration sits in a generic. For a handle, it is the type of the resource.
- `represents_descriptor_handle` tells whether the type is a `uint2` or a `uint64_t`, the types that stand for a handle in a layout. Where a layout has no declared type, such as in a `Tuple`, such a value can be a handle or plain numbers. The method is `#[doc(hidden)]`.
- `optional_value` returns the `T` of an `Optional<T>` of the core module.
- `is_structured_buffer` tells whether the type is a structured buffer, read-only or read-write.
- `structured_buffer_element` returns the type of the elements of a structured buffer.

A structure of the user can have either name and show no fields, so `is_descriptor_handle` and `optional_value` compare modules. The generic of the type MUST come from the same module declaration as that of the `StructuredBuffer` that `ISession::getContainerType` creates, which is always the core module. The crate calls `getContainerType` only to get a type of the core module for a comparison, and `spReflectionGeneric_asDecl` only for the comparison of modules here. It offers neither (Sections 9.5 and 12).

`TypeLayout::hides_contents(self) -> Result<bool>` tells whether reflection shows a structure without fields for a type of Slang whose values can hold more, such as an address or numbers. Examples are `NativeString`, `DifferentialPair<T>`, `CoopVec<T, N>`, and `TensorView<T>`. `slang-rhi` and `slango` use the method to tell these types from an empty structure of the user.

`hides_contents` and `represents_descriptor_handle` MUST stay `#[doc(hidden)]`, because their answers follow how the recorded Slang lays out its own types, and only `slang-rhi` and `slango` need them. The promise of ARCH-41 of the architecture design therefore does not cover them.

`hides_contents` MUST return `true` for every structure without fields of the modules `core` and `glsl` that is not in this list, so that a type that Slang adds later counts too. A type belongs in the list only when it holds no address and has no size in the generated code, because a hidden size shifts the fields after it (KB-66):

- `Conditional<T, false>`, which holds no value. The layout of a `Conditional<T, true>` is that of its `T`.
- `Tuple<>`, which has no parts. The layout of any other `Tuple` has a field for each part.

On the CPU, the fields after a value of either type were at the offsets that reflection gives (run). These two still count, although they hold no value:

- A `Conditional` whose flag comes from a global type parameter and is `false`.
- A `Conditional<T, false>` when more than 64 types make up its `T`, each counted as often as the full name repeats it, or when Slang does not give the parts of `T`.

The second limit exists because only the full name tells a `false` flag from a constant that the program has not set, and that name can be too long to read.

The method MUST take the module of a generic type from its generic container, and MUST NOT read its mangled name. That name holds every type argument, which can double with each level. Reflection gives no module for any other type, so the method reads it from the start of the mangled name that `ISession::getTypeRTTIMangledName` returns.

An empty structure of the user does not count, even with a name such as `NativeString`. The exceptions are a structure whose module is named `core` or `glsl`, and an `extern` or `export` structure without type parameters whose outermost namespace has one of these names.

A structure without fields also counts when the method cannot tell its module:

- Slang returns no type for it.
- Slang returns no module for a generic type, or no mangled name for another one.
- The type `StructuredBuffer` does not lead to the module `core`. The method uses it to check that both ways to find a module still work.

### 9.7. Accessors for Crates That Build on `slang-compiler`

SLC-40. `Module`, `EntryPoint`, `ComponentType`, `TypeConformance`, and `LinkedProgram` MUST each offer `session(&self) -> &Session`, which returns the session that the wrapper holds (Section 5.2). `slang-rhi` compares the raw pointer of a program's session with that of a device (RHI-7 of `docs/design/slang-rhi.md`), and without the accessor a caller gets the session only by consuming the wrapper with `into_raw`.

SLC-41. The crate MUST offer `pub fn with_slang_call_guard<R>(f: impl FnOnce() -> R) -> R`, which raises the Slang call guard of SLC-28 on the calling thread, runs `f`, and lowers the guard when `f` returns or unwinds. A crate that calls Slang through another native library, such as `slang-rhi`, wraps each such call in it, so that a method of this crate that the other library's callback reaches on the same thread panics as a reentrant call instead of entering Slang twice (Section 8 of `docs/design/slang-rhi.md`). The function itself calls no function of Slang, so it is not a call of SLC-32, and its documentation states that a method of this crate called inside `f` panics.

The guard is a counter in a `thread_local!` (CONC-4), so raising it adds no lock. Releases that wrappers make inside `f` wait until the counter falls back to zero, as SLC-28 states for releases during a call into Slang.

## 10. Threading

This section answers Q-12 of the architecture design.

SLC-21. Every wrapper, `SessionBuilder`, every reflection handle, and every iterator over them MUST be neither `Send` nor `Sync`, and the crate MUST NOT write `unsafe impl Send` or `unsafe impl Sync` for any of them.

Slang documents the global session and the objects created from it as not thread-safe and the front end as not reentrant. Slang also gives no guarantee about adding or releasing references from unrelated threads, and it keeps state per thread (Section 3.5). A type that crosses threads would let two threads call one object graph, which corrupts it.

SLC-22. The types `Error`, `ErrorKind`, `Operation`, `Diagnostics`, `CompilerOptions`, `Target`, `GlobalSessionBuilder`, every enumeration of values, and every value newtype and record MUST be `Send` and `Sync`, with a compile-time assertion test for each (CONC-1). The value newtypes and records are `OptionName`, `TargetIndex`, `reflection::ResourceShape`, and `reflection::LayoutUnits`.

The enumerations of borrows `Component` and `SpecializationArg` are neither, because each variant borrows a wrapper or holds a reflection handle (SLC-21). The documentation of each type and the crate documentation state it.

These types hold no foreign handle, and a lost `Send` is a breaking change that no other test detects. `Compiled<T>` is `Send` and `Sync` when `T` is.

The reasoning is this. Every wrapper is a cheap clone of a handle into one shared graph of Slang objects (Section 5.2).

`Send` on one handle would therefore let a clone move to another thread while the original stays, which is shared use of the graph, the case that Slang forbids without external synchronization. A sound `Send` would need a proof that no other handle to the same graph exists on another thread, which reference-counted handles cannot give.

The atomic reference counts of the implementation (Section 3.5) are an implementation detail of the recorded commit, which the documentation tells users not to rely on. The thread-local syntax tree builder (Section 3.5) is a hazard even for a move of a whole graph, which one run survived but nothing proves. Every wrapper stays on the thread that created it.

A program that compiles on several threads creates one global session on each thread, which Slang supports (Section 3.5). Two alternatives remain possible: one owning type that holds a whole quiescent graph and is `Send` as a unit, and a `Sync` view of a linked program that exposes only the five methods that Slang documents for concurrent code generation. `slango` needs neither, because it compiles on the calling thread and releases every Slang object before a load returns (Sections 7.1 and 11 of `docs/design/slango.md`).

SLC-28. The crate MUST keep a crate-private Slang call guard for each thread, which counts the calls from this crate into Slang that are in progress on the thread. It MUST follow these rules, because Slang's front end is not reentrant, and a Slang object released during a call on the same thread can leave that call holding a freed pointer (Section 3.5):

1. Every call from the crate into Slang, including `release` and excluding `addRef`, runs with the guard raised, and every vtable function of a Rust-implemented COM object runs the user's code with the guard raised.
2. A public method that would call Slang while the guard is raised makes no call into Slang and panics. The message has the form that ERR-5 of the coding standard gives for a reentrant call.

   It begins with `reentrant call:`, names the method, and says that Slang is not reentrant and that a `FileSystem` implementation must not use the session. Creating a global session is such a method.
3. A wrapper dropped while the guard is raised does not call `release`. The crate moves its owning pointers to a per-thread list and releases them, in the order in which they were dropped, when the guard falls back to zero, before control returns to the code that called the crate.

   A release that a deferred release causes is deferred and drained the same way. When the per-thread list is already destroyed, which happens only while the thread exits, the crate does not release the pointer and leaks its reference instead, because a leak is sound and a release during a call is not (UNS-4).

A reentrant call is always a programming error in the user's code, never a condition that a correct program handles.

The guard is raised on a thread while a call of the crate into Slang is in progress there, and while the closure of `with_slang_call_guard` runs (SLC-41). The Rust code that can run on the thread during a call of the crate is code that Slang calls back, which in this design is the user's `FileSystem` implementation and its destructor (Sections 8.3 and 8.4). During `with_slang_call_guard`, it is the closure and any callback that another native library makes on the thread, so a reentrant call is possible there while the custom file system is deferred.

Every wrapper is neither `Send` nor `Sync` (SLC-21), so no code on another thread can reach the graph. Code on the same thread reaches a wrapper while the guard is raised only from inside a callback, through per-thread state such as a session kept in thread-local storage, or from inside the closure of `with_slang_call_guard`.

Returning an error for this case would make every method that calls Slang return a `Result` and every iterator yield `Result` items, for a condition that a correct program never meets. So the method panics instead, and each method returns a `Result` only where it can fail for another reason (Sections 6 and 9.2).

The panic starts in Rust, before any call into Slang, inside the user's callback, so nothing unwinds into C++. Its outcome depends on the callback:

- In `load_file`, the boundary of SLC-18 catches the panic. The load fails with kind `FileSystem` and the panic text, and the session is poisoned, as for any other panic in the user's code.
- In the destructor of the user's file system, which `release` runs without catching a panic (Section 8.4), the panic aborts the process, as any panic from that destructor does.
- When the application builds with `panic = "abort"`, the panic aborts the process in both cases.

Each outcome is sound, so soundness does not rely on the panic unwinding (ERR-5). Creating a global session inside a callback panics by the same rule.

A drop does not panic, because a drop cannot report a failure, runs during unwinding as well, and a panic in a destructor during unwinding aborts the process. Rule 3 therefore keeps a drop inside a callback sound without a panic.

`Clone` is allowed while the guard is raised, because `addRef` only increments an atomic count (Section 3.5) and starts no front-end work. A method that makes no call into Slang, such as `GlobalSession::build_tag` and the methods of `Blob`, which read what the crate recorded when it created the object (Sections 6.3 and 6.7), does not check the guard.

The private module `guard` keeps two `thread_local!` statics: the count of calls in progress and the queue of deferred releases. The same module holds `abort_on_exception`, which wraps each single call into Slang inside a public method that the Slang call guard already covers, including each call of `next` of the iterators of Section 6.5 and `Blob::from_raw` (Section 11.6).

The two serve different ends. The Slang call guard refuses reentrant calls and defers releases, and `abort_on_exception` stops a C++ exception that escapes one call.

ERR-5 of the coding standard permits the panic of rule 2 as its exception for a callback that re-enters a native library that is not reentrant. This design meets the four conditions of that exception:

1. The panic happens in Rust before any call into Slang.
2. The boundary of SLC-18 catches it, or, in `release`, the abort at the boundary stops the process (Section 8.4), so nothing unwinds into C++ either way.
3. Every method that can reach it documents it under `# Panics` (Section 14).
4. This section states the case.

A reentrant call is a bug in the caller's code, not in the crate, so the message begins with `reentrant call:` and not with `internal error:`, which would blame the crate. The `panic!` is the fourth kind of ERR-6 and carries a lint exception for `clippy::panic` whose reason says that a reentrant call is a bug in the caller's callback and that the guard panics before the call reaches Slang (LINT-1).

The refusal of a reentrant call follows from Slang's documentation (Section 3.5) and stays. The deferral of releases rests on a reading of the implementation, not on a run, and is conservative. The change that confirms CA-15 with its test can release at once, which is not a breaking change.

SLC-28 keeps library state in `thread_local!` statics. CONC-4 of the coding standard permits this for a guard that protects calls into a native library that is not reentrant, when the design document states the invariant. Slang is not reentrant (Section 3.5), and Section 11.2 states the invariant that the rule upholds.

The state cannot live in a value that the user holds, because a reentrant call reaches Slang through a wrapper that the user's callback took from its own storage, with no path to any value of the outer call.

CONC-4 gives as one reason against statics that two versions of a crate in one build each get their own. That holds here: each version of this crate keeps its own guard, so the rule holds within one version only (Section 17).

## 11. Soundness Invariants

This section states the invariants on which the unsafe code of the crate relies, so that each `# Safety` section and safety comment can cite the subsection that applies, in the form "Section 11.1 of `docs/design/slang-compiler.md`".

### 11.1. The Owning Interface Pointer

A value of the owning interface pointer type holds a non-null pointer to a live object that implements the interface of its type parameter and was created by the recorded Slang (SLC-5). It holds exactly one reference to that object.

The adopting constructor is called only with the result of a call that Section 5.3 marks as returning a new reference. The constructor for borrowed returns is called only with a result that Section 5.3 marks as borrowed, while the object that owns it is still alive.

`Clone` adds one reference for the new value. `Drop` releases the value's reference once, either at once or, while the Slang call guard is raised, from the per-thread list when the guard falls back to zero (SLC-28).

A deferred pointer is released on the thread that dropped it, which is the thread of its graph (Section 11.2). When that list is already destroyed during the exit of the thread, the reference leaks and is never released, which is sound (UNS-4).

No other code adds or releases references (SLC-2). Each generated thunk calls through the vtable of the object that it receives, which lives as long as the object.

### 11.2. Parent References

Each wrapper holds the parent that Section 5.2 lists, declared after its own pointer. Hence the session outlives every component type, blob, and metadata object of the crate, so no component type reads its session's targets after the session is freed (Section 3.4). The global session outlives every session, so no session writes into a freed global session (Section 3.4).

Because wrappers are neither `Send` nor `Sync` (SLC-21), every call on a graph runs on the thread that created its global session, which is the external synchronization that Slang requires (Section 3.5). No call of the crate into Slang starts while another is in progress on the thread, because a method that would start one panics first.

No Slang object of the crate is released during such a call (SLC-28). So no front-end call runs inside another, and no call returns to a builder or a table that was freed during it (Section 3.5).

### 11.3. Reflection Handles

A reflection handle holds a non-null pointer that a Slang function returned for a wrapper that the handle's lifetime borrows. That wrapper keeps alive every owner of what the pointer points into (Section 3.9): the program layout by the component type, the syntax trees and type layout caches by the session, and the name pool by the global session through the session (Section 5.2). The borrow prevents the wrapper from being dropped while the handle lives, and a string borrowed from a handle carries the same lifetime.

Each call that takes an index checks it first, and each call receives a non-null handle (SLC-20). Every method that takes a wrapper or a reflection handle as an argument checks that it belongs to the session of `self` before any Slang call (SLC-7). So no Slang cache of one session, such as the type layout cache that `ProgramLayout::type_layout` fills, keeps a pointer into the syntax trees of another session (Section 3.9).

### 11.4. Strings and Slices From Slang

A slice built from a blob obeys these rules:

- It uses the pointer and size that the blob reports, read once when the crate adopts the blob.
- It is empty for a null pointer with size zero.
- A null pointer with another size, and a size above `isize::MAX`, are an error of kind `Internal` (FFI-5).
- It borrows the `Blob` wrapper that owns the reference.
- `as_spirv_words` reinterprets the bytes as `u32` words only when they are aligned for `u32` and their length is a multiple of four, and returns `None` otherwise.

Diagnostics are read from their blob before the result code of the call, on success and on failure, with one trailing NUL removed when Slang counted it in the size. A diagnostics blob with a null pointer and a size other than zero gives empty text. Diagnostics are copied into a `String` before the blob is released.

A `&CStr` from Slang is created from a non-null pointer and immediately bound to the lifetime of its owner as Section 3.3 states it, or copied (FFI-4). The name and file path of a module, and its dependency file paths, borrow the `Module` wrapper.

That wrapper keeps the module, its session, and through the session its global session alive, the three owners of Section 3.3. A string passed to Slang is a `CString` bound to a variable that outlives the call (SLC-15).

The descriptor of a session and its option entries obey these rules across the call of `createSession`, and every later call that passes a descriptor or option entries obeys the same rules:

- Every string is converted to a `CString` and stored in its final container before a pointer to any of them is taken. The containers are the prepared list of each list of options, the vector of search paths, the vector of macro names and values, and the profile and capabilities of each target. No `CString` moves after a pointer to it exists, which keeps the pointers valid under the aliasing rules that Miri checks.
- Raw pointers are taken from those containers only afterwards, through shared references.
- The raw entries of a list of options are a value whose lifetime borrows the prepared list that owns their strings, so the compiler rejects entries that outlive their strings. The string fields of an integer entry point to a static empty C string, so no string field is null (SLC-16).
- The arrays of target descriptors, of search path pointers, and of macro descriptors, and the session descriptor itself, are local variables of the function that calls `createSession`. The call happens in that function, so every pointer of the descriptor stays valid until the call returns. An empty array is passed as a null pointer with the count 0.
- Slang copies every string and array during the call (Section 3.2), so nothing has to live longer.

### 11.5. Rust-Implemented COM Objects

The crate has no Rust-implemented COM object, because the custom file system that would add them is deferred (Section 8). These invariants bind the objects when it is added.

A Rust-implemented COM object is a `#[repr(C)]` struct whose first field points to a `static` instance of the generated vtable struct of its interface, followed by an `AtomicU32` reference count and the Rust state. It is allocated with `Box`, starts with count 1, and frees itself in its own `release` when the count reaches zero, so Slang never frees memory that Rust allocated (FFI-11). `addRef` and `release` change the count atomically, with release ordering on the decrement and an acquire fence before the free (CONC-5).

`queryInterface` answers, with an added reference, only the identifiers of the interfaces whose vtable the object has, taken from the generated constants (COM-4). It returns `SLANG_E_NO_INTERFACE` and a null output for any other. The rule is per interface:

- The file system answers `ISlangUnknown`, `ISlangCastable`, and `ISlangFileSystem`. Its `castAs` returns the object without adding a reference for the same identifiers, and null for any other, which includes the internal identifier of Slang's cache and the identifier of `ISlangFileSystemExt` (Section 3.8).
- The blob answers only `ISlangUnknown` and `ISlangBlob` and has no `castAs`. `ISlangBlob` does not derive from `ISlangCastable`, so a blob that answered `ISlangCastable` would receive `castAs` calls at the `getBufferPointer` entry of its vtable (Section 3.8, SLC-17).

Slang's references keep the object alive after the crate releases its own, so soundness never depends on a Rust destructor running (UNS-4). A blob's bytes do not change while the blob lives, so a pointer returned by `getBufferPointer` stays valid for as long as Slang holds the blob.

Every vtable function that runs the user's code, including `release` when it drops the user's object, runs it with the Slang call guard raised (SLC-28). A method of a wrapper that the user's code reaches therefore panics before it calls Slang.

The panic is caught at the boundary of the vtable function (SLC-18) or, in `release`, aborts the process (Section 8.4). A wrapper that the user's code drops releases nothing until the outermost call of the crate returns.

The user's state is `Send + Sync`, so a call from any thread on which Slang runs a session call is sound. That the guard covers every call of the user's code rests on CA-11 of Section 15: Slang calls a custom file system only during a call into a session or an object created from it, on the thread of that call.

Each vtable function is defined `extern "system"` and stored in its `"system-unwind"` field through a conversion of the function pointer (Section 8.4). So a panic that no `catch_unwind` of the function catches aborts the process at the boundary and never unwinds into Slang.

### 11.6. Panics and Foreign Exceptions

No panic leaves Rust through a function that Slang calls (SLC-18, FFI-7). A C++ exception does leave some calls of Slang for some inputs (Section 3.12, KB-1, KB-2, and KB-29), so the crate also has to make the arrival of a foreign exception in Rust defined.

The mechanism of this section is frozen, as Hard Rule 14 and the description of `slang-compiler` in Technology Decisions of `AGENTS.md` state. A new call into Slang still runs inside `abort_on_exception`, because `check-slang-call-guard` requires it. The mechanism is not extended: no further audit of which functions of Slang throw, no new test of an abort, and no new paragraph that begins with "Aborts".

A change that would have to modify the mechanism itself removes it instead. The generated declarations return to non-unwinding ABIs and the calls become direct, because the mechanism exists only to give a defect of Slang a defined outcome (Section 1.6).

These facts of Rust decide the mechanism:

- A foreign exception that unwinds into Rust through a function declared with a non-unwinding ABI, such as `"C"` or `"system"`, is undefined behaviour, by rule `panic.unwind.ffi.undefined` of [RUST-REFERENCE].
- Through an unwinding ABI, `"C-unwind"` or `"system-unwind"`, it is defined. These ABIs are identical to `"C"` and `"system"` except when the callee unwinds (rule `items.extern.abi.unwind` of [RUST-REFERENCE]).
- With `panic = "unwind"`, the exception unwinds through the Rust frames, and with `panic = "abort"`, the process aborts at the boundary (rule `items.fn.extern.unwind.behavior` of [RUST-REFERENCE], and [RFC2945]).
- The Rust ABI always permits unwinding (rule `items.fn.extern.unwind.intro` of [RUST-REFERENCE]), so the generated thunks, which are Rust functions, pass the exception on.
- While a foreign exception unwinds through Rust frames, their destructors run. `catch_unwind` on such an exception either aborts the process or returns an opaque error, and which one happens is unspecified, as the documentation of `catch_unwind` in [RUST-STD] states.

Rust therefore offers no defined way to turn the exception into an error.

SLC-32. The crate MUST make every call into Slang inside the crate-private function `guard::abort_on_exception`, because a C++ exception that escapes Slang would otherwise unwind through the crate's frames and run their destructors. The function MUST be the innermost frame around exactly one such call, and its closure MUST capture its arguments only by reference or by copy, so that the closure owns no value with a destructor.

Some of those destructors, such as the releases that SLC-28 defers, call Slang while it is in the middle of unwinding. A call into Slang is every call of a generated thunk or a C function of `slang-compiler-sys`.

The bindings declare every function of Slang with an unwinding ABI (SCS-10 and SCS-11 of the sys design), which makes the exception defined. `check-slang-call-guard` enforces where each call sits, the count of one call, and the absence of a `move` closure. The parts of this rule that it cannot see stay a judgement rule, as this section lists below.

`abort_on_exception` holds a value during the call whose destructor writes one line to standard error and then calls `std::process::abort`, and it disarms that value when the call returns.

The line is `slang-compiler: a C++ exception escaped from the Slang call <callee>, which Slang does not catch, so the process aborts`, where the callee is the name of the interface method or C function, such as `IModule::findAndCheckEntryPoint`. Writing it allocates nothing, and a failure to write it is ignored, because the process aborts next. ERR-6 of the coding standard permits this abort in a library crate.

This is the invariant that the `// SAFETY:` comments of the crate cite for a call into Slang. Every call of the crate into Slang runs inside `abort_on_exception`, as the innermost frame around exactly one call, and its closure owns no value with a destructor.

The value that `abort_on_exception` holds is therefore the first value with a destructor that a foreign exception reaches. When the program builds with `panic = "unwind"`, the process aborts with the line of SLC-32 before any other destructor of the crate or of its caller runs, and before any release can enter Slang again.

The custom checker `check-slang-call-guard` of Section 6.9 of the tooling design enforces the placement part of SLC-32. It checks every call into Slang in `crates/slang-compiler/src`, outside `fake.rs` and inline `#[cfg(test)]` modules, and a call in the body of a macro counts once. It fails in these cases:

- The call is not in a closure literal passed to `abort_on_exception`, or sits in a closure or `fn` item nested in that closure.
- Such a closure makes no call or more than one call into Slang, is a `move` closure, or is not a closure literal.
- A thunk or C function is named without being called.

It learns the names of the C functions and thunks from the generated bindings. These parts of SLC-32 stay a judgement rule, because the checker cannot see them (Hard Rule 4 of `AGENTS.md`):

- Whether the closure owns a value with a destructor, other than through `move`, such as a value that a closure without `move` captures by value through the way it uses it.
- A call into Slang that a macro defined outside the crate's sources makes.
- A call through a function pointer that the checker does not see named, such as an entry read from a vtable.
- An interface reached through a name that neither `use ... as` nor a type alias gives, such as a glob re-export under another name.
- A function named `abort_on_exception` that is not the guard, because any path that ends in `abort_on_exception(` counts as the guard.
- Whether the name of the callee in the first argument of `abort_on_exception` names the call that the closure makes.

The tests of Section 13.3 observe the abort on Linux, Windows, and macOS. A child process of the test binary calls `entry_point_with_stage` with the input of KB-1 (Section 3.12), and a second child calls the raw `getLayout` through `abort_on_exception`. In both, the parent observes the line of SLC-32 that names the call, no output that the call returned, and the status of an abort.

The status is the signal `SIGABRT` on Linux and macOS, and `0xC0000409` on Windows, which `std::process::abort` produces there. On Windows this shows that the search for a handler found one, the `catch_unwind` of the test harness, and that the cleanup reached the guard.

A third test replaces the exception with a Rust panic and shows that a destructor of an outer frame does not run. The same outcomes hold with Slang linked statically.

These outcomes are defined, and this design accepts them:

- With `panic = "abort"`, the process aborts at the boundary of the call, and `abort_on_exception` does not run, so no line appears.
- A direct user of `slang-compiler-sys` gets defined behaviour without the guard: the exception unwinds through the user's frames and runs their destructors, as the crate documentation of `slang-compiler-sys` states (Section 13 of the sys design).
- A callback type that Slang calls stays non-unwinding, and a Rust-implemented vtable defines its functions `extern "system"` (Section 8.4), so a Rust panic in either aborts at the boundary.
- A `release` in `Drop` goes through `abort_on_exception` as well. A C++ destructor that throws calls `std::terminate` inside Slang, because a C++ destructor does not let an exception leave it, so no exception escapes a release.

One outcome is reasoned and not tested. On a thread that C++ code created, no Rust frame can catch the exception.

With the two-phase unwinding of Linux and macOS, the C++ runtime then calls `std::terminate` before any cleanup runs, and the process aborts without the line of SLC-32. Threads that Rust creates and `main` have a frame that catches, so this does not arise for them.

The guard adds no measurable time to a call. It grows the code by the landing pads of the guarded calls, about 2 percent of a small program.

The consequence for a user is that the inputs of KB-1, KB-2, and KB-29 of Section 3.12 abort the process instead of returning an error. The crate documentation states this as the general case. Section 14 lists the methods that state it in a paragraph of their own.

A C++ shim that turns the exception into an error is rejected, because it would make every build of the crates need a C++ compiler and would change the frozen mechanism.

The crate still checks every index and pointer before the call (SLC-20, Section 6.7), which removes the inputs that raise internal errors or read out of bounds in Section 3.6.

### 11.7. Raw Escape Functions

`from_raw` requires these conditions of its caller, and breaking any of them is undefined behaviour:

- The pointer is non-null and points to a live object that implements the interface of the wrapper and was created by the recorded Slang.
- The caller owns one reference and transfers it.
- The parent argument is the wrapper of the object that Slang created this object from.
- The object and its graph are not used on another thread while the wrapper exists.
- For `Session`, the third argument is the number of targets that the session was created with, because the session interface cannot report it, and the crate checks every target index against it (Section 6.4).
- For `LinkedProgram`, the component type is fully specialized and linked (Section 3.2).
- For `ComponentType` and `LinkedProgram`, the third argument is the number of entry points of the component type. The crate checks every entry point position against it before it passes the position to Slang, because a position past the end reads and writes out of bounds inside Slang (Sections 3.6 and 6.7).
- For `Blob`, the bytes of the blob do not change or move while it lives. `Blob::from_raw` checks the pointer and the size itself and fails when they cannot form a slice (SLC-4).
- For `reflection::Type`, which is not counted, the conditions on references and parents do not apply. Instead, the type was returned by a reflection function for an object of the session that the second argument borrows, and stays alive while that session lives (Section 9.1).

`into_raw` of a wrapper that has a parent returns the parent with the pointer (SLC-4). The caller that releases the raw object keeps that parent alive until the release has returned, or passes both back to `from_raw`. A caller that releases the raw object after it dropped the parent can make Slang write into a freed object (Section 3.4).

`into_raw` uses `ManuallyDrop`, not `mem::forget` (COM-11). `as_raw` does not change the count, and the pointer it returns is valid only while the wrapper lives.

## 12. Surface Left Out

This section answers Q-15 of the architecture design. This table lists the Slang surface that the safe crate does not wrap, with the reason. A user who needs one of them calls the functions of `slang-compiler-sys` on the pointer that `as_raw` returns, within the shared safety contract of that crate.

| Surface | Reason |
| --- | --- |
| Everything marked deprecated in the headers, including `ICompileRequest`, `createCompileRequest`, `addBuiltins`, the downstream compiler prelude functions, `ISlangSharedLibrary_Dep1`, and deprecated enumerators | Deprecated, and the modern interfaces replace it. Section 4.3 of the sys design already excludes the compile-request API |
| Interfaces whose names end in `_Experimental`, the functions marked "NOTE! API is experimental and not ready for production code", and the core module functions | Documented as experimental and able to change or disappear between releases |
| `slang_shutdown` | Breaks every later compile in the same process (Section 3.4) |
| The record and replay functions | Process-wide debugging state that replaces objects with proxies (Section 3.10) |
| The byte-code runner and the target `SLANG_HOST_VM` | A virtual machine, not compilation or reflection |
| Loading host-callable code into the process through `getEntryPointHostCallable` and `ISlangSharedLibrary`, and the shared library loader | Runs generated native code in the process. `CompileTarget::ShaderHostCallable` returns the generated code as a blob instead (SLC-42) |
| `ISlangWriter`, `ISlangProfiler`, `ISlangClonable`, `ISlangMutableFileSystem`, `getResultAsFileSystem` | No modern method takes a writer, and the result file system is documented as work in progress |
| `parseCommandLineArguments`, `getSessionDescDigest` | Return a descriptor that points into a hidden allocation, and the builders replace them |
| `IModule::writeToFile` and the setters that change the global session for downstream compilers and language preludes | Write files or change shared state, and `serialize` covers `writeToFile` |
| Coverage and synthetic-resource metadata | New interfaces reached through uncounted `castAs`, not needed for compute kernels. The metadata of cooperative types and the bindless metadata are wrapped (SLC-39, SLC-65) |
| `getEntryPointHash`, `ISession::getTypeLayout`, `getContainerType`, `getDynamicType`, `getTypeRTTIMangledName`, `getDeclSourceLocation`, `loadModuleInfoFromIRBlob`, `isBinaryModuleUpToDate` | Not needed by the example or by `slango`, and each can be added later without a breaking change. The crate calls `getContainerType` and `getTypeRTTIMangledName` internally (Section 9.6) |
| The C++ wrapper classes of reflection | Inline C++, not part of the bindings (Section 3.9) |
| The reflection families of Section 9.5 | Not needed to print parameters or to bind the parameters of compute kernels |

## 13. Tests

### 13.1. Layout and Tiers

The crate has one integration-test binary, `crates/slang-compiler/tests/compiler/`, with its root `main.rs` and its tests in sibling modules (TEST-10). Every test that calls Slang sits in a module named `ffi`, which the nextest profile `default-miri` skips (SCS-33). No test of this crate needs a GPU adapter, so every test is in the default tier and runs in CI on Linux, Windows, and macOS (Section 11 of the architecture design).

The unit tests sit in each module. The tests of `guard` that start a child process sit in its module `guard::tests::ffi` (Section 13.3), so Miri skips them. The `ffi` tests of the integration-test binary `compiler` sit in the modules `ffi`, `ffi::compile`, `ffi::exceptions`, `ffi::paths`, `ffi::reflection`, `ffi::session`, `ffi::settings`, and, with the feature `vendored`, `ffi::vendored`, and `ffi::support` holds their helpers.

The test recipes of the tooling design cover the crate, and their library path lets its `ffi` tests and doctests load Slang (SCS-32 of the sys design).

SLC-23. An agent MUST make each test that exercises a failure assert the documented `ErrorKind`. It MUST add tests of the failure paths of each public operation in the change that adds the operation, including these cases:

- Malformed source.
- Interior NUL bytes.
- Invalid UTF-8 where a call can return it.
- Missing modules and files.
- Indexes out of range.

Failure paths rarely run in normal use. A panic on malformed input violates ERR-5 (TEST-6).

### 13.2. Unit Tests

Unit tests that need no Slang cover these cases:

- The mapping of SLC-11 for every row of its table, including the rows for one operation, the precedence of the first matching row, and a code that the header does not name.
- Every conversion of SLC-14 in both directions, including an unknown value from Slang, the value of an alias, and the value of a sentinel.
- The encoding of every typed option of Section 7.2 into Slang's entry.
- `OptionName::new` at and around the sentinel and at 79, 111, and 159, and `TryFrom<i32>`, which agrees with it at each of these values.
- The order of `LanguageVersion`, `OptimizationLevel`, `DebugInfoLevel`, and `TargetIndex`, and the structural equality of `CompilerOptions`, `Target`, and `GlobalSessionBuilder`, including the order of option entries and the difference between an unset setting and one set to Slang's default.
- A module path that is not UTF-8, on Unix, rejected before any call, and a module path given as a `PathBuf`.
- An identifier of `type_conformance` passed unchanged, and `None` passed as -1.
- The order of the entries of Section 7.1: a typed setter replaces an earlier typed or raw entry of its option, the warning setters add an entry at each call, and the raw setters add entries whose string fields are never null.
- The descriptor that `SessionBuilder::build` passes to the fake's `createSession`, read back from the fake's log for every setting, and Slang's defaults for every setting that the builder leaves unset.
- SLC-31: for each of the four settings that Slang takes from fields of `TargetDesc`, a setting on the session only, on the target only, on both with the target's value winning, and on neither. Raw entries read as Slang reads them, including `EmitSpirvViaGLSL` and `EmitSpirvMethod`.
- SLC-6: each of the four options that a target rejects, set through a typed and a raw setter on the second of two targets, rejected with its full error text before any call into the fake. The same options accepted in the options of the session.
- SLC-6, other cases: a NUL byte in each kind of string, a search path that is not UTF-8 on Unix, a builder without a target, and an unknown profile and capability, each rejected before `createSession`. A failing result code and a null output of `createSession`.
- `Session::target_index` at each position below the target count and past it.
- The Slang call guard for `SessionBuilder::build`, and the release of a session dropped while the guard is raised.
- The release order of SLC-3 for a session, the hand-over through `into_raw` and `from_raw`, the handle that `into_raw` returns, which keeps the global session alive, and clones that share one session.
- The assertions of SLC-22.
- The sentinels of SLC-13.
- The comparison of SLC-5 with the build tag of the build information, with a build tag of another build, with a prefix of that build tag, and with a missing build tag.
- The order of creation of Section 6.3, through a private function of `GlobalSession` that takes the read of the build tag and the call that creates as closures, so that a test records which of them ran.
- A build tag of another build and a missing build tag fail with `VersionMismatch` after the read alone. A failing result code and a null output fail after the creating call. A matching build tag adopts the created global session with the descriptor that the builder set.
- SLC-34 on the fake: a loader passed to the private function of creation is installed on the created global session, which the fake records as the event `SetSharedLibraryLoader` with the address of the loader, before the function returns the global session and before its release when it is dropped.
- The text of `Error`'s `Display`, part by part (Section 6.9).
- The counting behaviours of Section 5.3 on the fake, and the cast of Section 5.4 to an interface that the object lacks and with a null output.
- The checks of an entry point position and a target index before any call.
- A negative count of loaded modules, entry points, dependency files, or specialization parameters, reported as `Internal`, and a count of dependency files that shrinks or turns negative during the iteration.
- A blob with a null pointer and a size other than zero, or a size above `isize::MAX`, reported as `Internal` and released. A null pointer with size zero read as empty. Aligned and misaligned blob bytes for `as_spirv_words`.
- A null blob from `slang_createBlob`, reported as `Internal` before the load.
- The error of a NUL byte, which leaves out a long text.
- `abort_on_exception` returning the value of a call that returns.
- The conversions of every reflection enumeration, `LayoutSize`, `LayoutUnits`, `ResourceShape`, and the binding numbers of SLC-13.
- On the fake, `layout` with its diagnostics, its check of the target before any call, and its panic on a reentrant call.
- The conversions of `Scope` and `CooperativeMatrixUse`, each with an unlisted value as `Unrecognized`.
- SLC-39 on the fake: the four lists read through the interface that `castAs` returns, with the calls in the log, `None` for metadata without the interface, a failing record with its result code and the operation `QueryMetadata`, an unlisted value in a record as `Unrecognized`, and a read while the guard is raised, which panics before it calls the fake.
- SLC-65 on the fake: both answers read through the interface that `castAs` returns, with the calls in the log, and `None` for metadata without the interface.
- SLC-41 on the fake: `with_slang_call_guard` returns the value of its closure, defers a release until the outermost of two nested calls returns, lowers the guard when the closure unwinds, and makes a method called inside it panic before it calls the fake.

These tests also run under Miri, except those in `guard::tests::ffi`.

### 13.3. Integration Tests That Call Slang

The `ffi` tests cover these cases. A case is in the module `ffi::compile` unless it names another module:

- The flow of Section 6.2 up to code generation for each target of `CompileTarget` that `check_target_support` reports as supported, and a printed line for each target that it reports as unsupported. Every target of `CompileTarget` except `Ptx` and `ShaderHostCallable` is supported with the SDK (Section 3.11), so the unit tests of the mapping cover the kind `Unsupported` of `check_target_support` (Section 13.2). `Ptx` is supported only where Slang finds NVRTC, which the development container has and the CI runners lack, and `ShaderHostCallable` where it finds a C++ compiler. One linked program also generates code for four targets.
- Warnings returned on success, and malformed source with kind `Compile` and the diagnostic `E30015`.
- A missing module with kind `Compile` and the diagnostic `cannot open file`, and a second load of the same name, by name and from source, with kind `NotFound` and empty diagnostics (Section 3.4).
- A second load of a module name with different source, with `E38202`, and with identical source, which returns the same module.
- A module and a linked program used after the user dropped every other handle to their session and global session, which crashed without parent references (Section 3.4) and is the regression test of SLC-3.
- The name, the file path, the entry points, the dependency files, and the loaded modules of a module loaded from a file, and an entry point that does not exist, with kind `NotFound`.
- `serialize` and `load_module_from_ir` in a second session, and bytes that are not a module, with kind `NotFound`.
- `link` that returns its input, and `link_with_options` on such an input, whose options then apply to the input (Section 6.6).
- Metadata that reports a used and an unused binding, and `entry_point_metadata` for an entry point whose code generation fails, with kind `Compile`.
- `specialize` that fills a generic parameter, and wrong arguments with `E38029` and `E38025`.
- `rename_entry_point` on two specializations of one generic entry point, which share a program under two names, in the layout and in the SPIR-V.
- `type_conformance` that composes, and a type that does not conform, with kind `Internal`.
- `entry_point_with_stage` on a function without a `[shader]` attribute, and on a name that the module does not define, with kind `Compile` and `E38000`.
- Blobs and metadata that stay valid after every other object is released (Section 3.3).
- In the module `ffi::session`: a session with four targets, which are SPIR-V with a profile, a capability, and the typed options that a target accepts, WGSL, HLSL with a profile, and Metal. Also a session with every setting of the builder, including every typed option and one raw option on the session, and sessions with the four settings of SLC-31 on the session, on a target, and on both. The documentation of these tests states that they show only that Slang accepts the descriptor, and no effect of any setting.
- In the module `ffi::session`: `target_index` at each of four targets and past the end, and every error of SLC-6 against the real Slang. These are:

  - A builder without a target.
  - A NUL byte in each kind of string.
  - A search path that is not UTF-8, in a form for Unix and one for Windows.
  - `LanguageVersion` on a target, which the same options on the session then pass.
  - An unknown profile and capability.
- In the module `ffi::session`: a session that keeps its global session alive after the user dropped every other handle to it, the hand-over through `into_raw` and `from_raw`, and a raw session released while the global session that `into_raw` returned keeps the global session alive.
- In the module `ffi::reflection`: the checks of SLC-20, `TypeLayout::field_layout` at each position that `find_field_index_by_name` and the iterator `field_layouts` give, the lookup by name in a `Tuple`, an `Optional`, and a structure that inherits, the counter range of `explicit_counter_binding_range_offset` as `Some` and `None`, the parameter categories, binding ranges, binding spaces, and binding numbers that Slang computes for explicit bindings, and the snapshots described below.
- In the module `ffi::paths`: relative paths against the working directory (Section 3.8).
- The checks of SLC-7, for `compose` with a component, `specialize` with a type, `type_conformance` with a type and with an interface, and `ProgramLayout::type_layout` with a type, each from another session, with kind `InvalidArgument`.
- The check of a `TargetIndex` against the target count of the session at every call that takes one, with kind `InvalidArgument` and no result code.
- Two global sessions on one thread that each create a session and are dropped in either order, and a global session on another thread (Section 3.5).

The custom file system, when it is added, brings the `ffi` tests of SLC-28 and of CA-15:

- A `load_file` that calls a method of a session that it keeps in thread-local storage makes the outer load fail with kind `FileSystem` and a text that names the method. It leaves the session poisoned, so that its next call also fails with kind `FileSystem` (SLC-18).
- A `load_file` that drops the last handle to another session of the same global session lets the outer load succeed, with the release made after the load returns.
- The test of CA-15 makes the same drop, with the deferral bypassed through the raw bindings and freed memory overwritten.

The module `ffi::settings` holds a test for each behaviour of a setting that needs a module to load or code to generate. Section 3.7 records what they observe:

1. `use_up_to_date_binary_module`: turning the check on makes Slang compile changed source again instead of loading an out-of-date `.slang-module` file, and its value wins over a later raw entry of `UseUpToDateBinaryModule`.
2. `matrix_layout_mode`: row-major and column-major give different SPIR-V, and a raw entry of `MatrixLayoutRow` or `MatrixLayoutColumn` wins over it.
3. The four settings of SLC-31: the line directive mode, SPIR-V through glslang, which shows in the generator word of the SPIR-V header, the floating-point mode, which shows in the decorations of SPIR-V and not in HLSL, and the scalar layout. Each set on the session reaches a target, and a target's own value wins. Generation through glslang without the library is not tested, because the SDK provides it.
4. A module imported through a search path, and a macro of `define` that the source uses. Without either, the load fails with kind `Compile`.
5. The warning options, by number and by name: `warnings_as_errors` turns a known warning into an error, `disable_warning` silences it, and an unknown name gives a successful load whose diagnostics hold `E31111`.
6. The effect of `language_version`, `optimization`, `debug_info`, `vulkan_use_entry_point_name`, `force_dx_layout`, `force_c_layout`, `preserve_parameters`, and `skip_spirv_validation` on the generated SPIR-V, with the same output for an option on the session and on a target. `skip_spirv_validation` leaves every byte of the output unchanged, which the test asserts.
7. A capability permits code that needs it only under the raw option `RestrictiveCapabilityCheck`, which the test sets (Section 3.7).
8. `link_with_options`: the three layout options change the code but not the reflected layout, `preserve_parameters` changes the code as on the session, `vulkan_use_entry_point_name` and `debug_info` change nothing, and options added after code was generated from the same object have no effect. The test of the reflected layout reads it through `layout`.
9. `downstream_args`: two include directories for `nvrtc` let PTX compile, and an include directory followed by an unknown option makes the generation of PTX fail with kind `Compile` and diagnostics that name the option. The test prints a line and returns where `check_target_support` reports PTX as unsupported, such as on the CI runners.

The tests of this crate run on both routes: through the test recipes on the dynamic route, where the SDK provides `slang-glslang`, and through `test-vendored` with the feature `vendored` (SCS-63 of the sys design). The module `ffi::vendored`, compiled only with the feature `vendored`, holds the two tests of the loader that `docs/design/slang-glslang-sys.md` assigns to this crate (Section 9 of that design). Both compile one compute shader to SPIR-V with the profile `spirv_1_5` in a new session. The entry point calls a helper function from two places, and the optimizer inlines it, so the optimized SPIR-V holds one `OpFunction` and no `OpFunctionCall`:

- `a_global_session_of_the_crate_optimizes_spirv_through_the_installed_loader`: a global session that `GlobalSession::new` created returns SPIR-V with one function and no call, and diagnostics without `failed to load downstream compiler 'spirv-opt'`.
- `a_global_session_without_the_loader_returns_unoptimized_spirv_and_names_the_missing_optimizer`: a global session created through `slang_createGlobalSession2` of the raw bindings and adopted with `from_raw`, in the same process, returns SPIR-V with more than one function and at least one call, and diagnostics that name the missing `spirv-opt` and `slang-glslang`. This holds when the dynamic loader finds no `slang-glslang` shared library, as under `test-vendored`, which removes the loader path variables.

No test of this crate depends on how the environment of a dynamic build provides `slang-glslang`, because the SDK always ships it (Section 3.11).

SLC-24. An agent MUST NOT add further `ffi` tests that drive hostile or invalid input through the calls of Section 3.6 that have no `try` in Slang to find which inputs let an exception escape. The crate does not guard against defects of Slang (Section 1.6) and the mechanism of Section 11.6 is frozen.

The existing tests of `ffi::exceptions` and `guard::tests::ffi` stay until a change removes that mechanism, which removes them with it. Each of them that lets an exception escape runs the call in a child process of the test binary and asserts the line of SLC-32, the status of an abort, and that the call did not return.

The modules `ffi::exceptions` and `guard::tests::ffi` each hold `child`, the body that a child process runs, which does nothing in a normal run. A child process selects its input through an environment variable. The tests are these:

- `specialize_with_invalid_and_deeply_nested_types_returns_errors` and `code_generation_with_the_checks_of_the_crate_bypassed_fails_without_an_exception` drive the inputs of Section 3.6 that return errors.
- `entry_point_with_stage_aborts_the_process_when_slang_lets_an_exception_escape` runs `entry_point_with_stage` on the input of KB-1 (Section 3.12) in a child process, through the public API.
- `get_layout_past_the_nesting_limit_aborts_the_process_through_the_guard` runs the raw `getLayout` on the nested specialization inside `abort_on_exception`, which is the path of every `layout`.
- `an_unwinding_call_aborts_the_process_before_an_outer_destructor_runs` replaces the exception with a Rust panic inside `abort_on_exception` and shows that no destructor of an outer frame runs. A Rust panic is not a foreign exception, so this test shows only the order of the abort and the destructors.
- Further tests in `ffi::exceptions` cover the inputs of KB-1 and KB-2 and lookups by names that return without an exception. They also cover the type layout of a type past the nesting limit, whose size is unknown, and a thread group size that a generic parameter sets, which is 0.

The additions of Sections 6.7, 9.6, and 9.7 get `ffi` tests in `ffi/reflection.rs` and `ffi/compile.rs`, with the failure-path tests of SLC-23:

- A module with an overloaded function, a generic function with a type parameter, a constraint, and a value parameter, a function marked `[Differentiable]`, and a function with a user attribute with arguments. The tests find each by name, also inside a type, list the overloads, read the attributes and the modifiers, walk the generic container, and specialize with argument types, including types that match no overload, which give `None`.
- A type or a parameter of another session, and a parameter that does not belong to the generic, which fail with kind `InvalidArgument` before any call.
- The metadata of a program that uses `CoopVec` for SPIR-V, whose cooperative vector types the test reads, and the metadata of a program without cooperative types, whose lists are empty (Section 3.9).
- The target metadata and the entry point metadata of three programs for SPIR-V, which report the use of the bindless heap for a program that reads a buffer through a handle, and no use for one that only declares the handle and for one without a handle (SLC-65).
- The declarations of SLC-44: the outermost parent of a function of the module, of a file that it includes, and of a namespace and a structure in it equals `Module::decl`, also in a file with a `module` declaration of another name. That of a function of an imported module and of the core module differs. The kinds of the parents are checked, and an overloaded handle gives `None`.
- The equality and the hash of the handles of Section 9.1: equal for one declaration and one specialization reached by each of the routes named there, and different for other declarations, other arguments, and another session.
- `hides_contents` on host-callable, CUDA source, and PTX, for types of Slang that hide what they hold, for the types that Section 9.6 lists as exceptions, and for empty structures of the user, some with the name of a type of Slang. One more test covers an empty type of the module `glsl` on SPIR-V. Another checks on host-callable that the method finishes within a time limit for generic types whose arguments double with each level.
- `session` of each wrapper of SLC-40 returns the session that created it, and a method of the crate called inside `with_slang_call_guard` panics without calling Slang, which a unit test on the fake also shows under Miri.

Tests of reflection output and of diagnostics text use `insta` snapshots of `ProgramLayout::to_json` and of a printed layout, which are deterministic for a given source and contain no path (TEST-2). `insta` is a development dependency, declared in `[workspace.dependencies]` (DEP-2). Snapshots of diagnostics avoid absolute paths, which differ between machines and platforms.

### 13.4. The Fake for Miri

TEST-7 requires a fake implementation of the interfaces under Miri, because Miri cannot call Slang.

SLC-25. The crate MUST have a test-only fake, written in Rust with the generated vtable structs, that implements `IGlobalSession`, `ISession`, `IModule`, `IEntryPoint`, `IComponentType`, and `ISlangBlob` far enough to model the counting behaviours of Section 5.3. The fake MUST free each fake object when its count reaches zero and record the order of releases.

These behaviours are a borrowed return from the module loaders, a new reference from the other factories, `link` returning its input, `specialize` setting its output on failure, a null diagnostics blob, and a diagnostics blob on success. A fake that does not model these cases does not exercise the counting paths whose mistakes are use after free, and Miri detects a use after free only when the fake frees the object.

Tests on the fake construct wrappers through `from_raw` and assert, under Miri, three things:

- Every object is released exactly once.
- A child is released before its parent.
- A module from a loader survives the session's own release of it while the wrapper holds it.

The C functions, which include every reflection function and `slang_createGlobalSession2`, cannot run under Miri. So reflection and the real creation of a global session are covered only by the `ffi` tests. The order of creation runs under Miri with closures in place of the C functions (Section 13.2).

Tests on the fake also check the Slang call guard of SLC-28:

- A method called while the guard is raised panics with the message of SLC-28 without calling the fake.
- Creating a global session while the guard is raised panics before any call.
- Wrappers dropped while the guard is raised are released only when it falls back to zero, in the order in which they were dropped.
- A wrapper dropped with the guard raised after the per-thread list was destroyed, at thread exit, leaks the reference.

When the custom file system adds Rust-implemented COM objects (Section 8), Miri also drives their vtables directly, as Slang would. The calls are these:

- `queryInterface` with known and unknown identifiers.
- `queryInterface` on the blob with the identifier of `ISlangCastable`, which returns `SLANG_E_NO_INTERFACE` and a null output (SLC-17).
- `castAs` with an unknown identifier.
- `loadFile` for a present, a missing, and a failing file.
- A panicking `load_file`.
- The release that frees the object.

A clean Miri run is not a proof of soundness (TEST-7).

The fake is the test-only module `src/fake.rs` of the crate, not part of the integration-test binary, because the owning interface pointer and the guard that its tests exercise are crate-private. Each fake object is a `#[repr(C)]` struct whose first field is a reference to a `static` instance of the generated vtable struct of its interface, so a pointer to it is a valid pointer to that interface. The struct then holds a reference count, a name, a shared log of events, the identifiers that its `queryInterface` answers, and the state of the fake.

Each counting call, each `queryInterface`, each other call that the crate makes, and each free is recorded in the log, which the test reads. When the count reaches zero, the object frees itself with `Box`, so Miri detects a use after free. The vtable functions of the fake are defined `extern "system"` and stored in their `"system-unwind"` fields through a `const fn` for each number of arguments, which converts the function pointer with a fully annotated `std::mem::transmute`, as Section 8.4 describes (FFI-7). The conversion is a `const fn`, because the vtables of the fake are `static`s. So a panic in a function of the fake, such as a failed `expect` of a test invariant, aborts the test process instead of unwinding, and no test relies on a panic that unwinds out of the fake.

The fake objects model these behaviours:

- The global session answers the counting methods, `getBuildTagString`, `checkCompileTargetSupport`, `findProfile` and `findCapability`, each of which knows one name, and `createSession`, which a test can make fail with a chosen result code.
- `createSession` reads the whole descriptor, every string, array, and nested array of option entries, into a snapshot in the log. So Miri checks every pointer of the descriptor during the call, and the tests read the snapshot back.
- The fake `ISession` answers the counting methods and `getGlobalSession`, and holds a counted reference to its global session, as Slang's session does. When it is freed, it releases that reference and then increments a counter in the global session, in the order of Slang's session (Section 3.4). A release order in which the session holds the last reference to its global session is then a use after free, which Miri reports.
- A script on the fake session chooses the result of each load, link, specialization, renaming, composition, and code generation. The fake models the borrowed return of a loader, which the fake session holds, and `link` that returns its input, a new object, or a failure.
- It also models `specialize` that fails with or without an output, a composite of one input that returns that input, code and metadata with null diagnostics or with diagnostics on success, `SLANG_E_NOT_AVAILABLE` with diagnostics, and a failed code generation that still writes a blob.
- A fake `IModule`, `IEntryPoint`, `IComponentType`, or `IMetadata` reads its session at every call, so a session freed too early is a use after free under Miri.
- A fake blob can hold an owning pointer until it is freed, so that a release can cause another release.
- A fake `IMetadata` logs each `castAs`. One that a test creates with records of cooperative types answers the UUID of `ICooperativeTypesMetadata` with a `#[repr(C)]` interface that lives inside the metadata object and has no reference count of its own, as Slang's does (Section 3.9), and returns null for any other UUID. One that a test creates with an answer for the bindless heap does the same for the UUID of `IBindlessResourceMetadata`. Every other fake metadata returns null.

`ITypeConformance` has no fake object, because a `Type` needs reflection functions, which Miri cannot run.

### 13.5. Thread and Lifetime Tests

The `Send` and `Sync` assertions of SLC-22 are unit tests that compile only if each type implements both traits. That a wrapper is neither `Send` nor `Sync` is shown by `compile_fail` doctests in the documentation of the type, which `cargo test --doc` compiles and which fail the check when the code compiles. They need no test dependency, and they show users the rule where they read about the type.

A type that shows the rule this way carries two such doctests: one requires `Send` of the type and one requires `Sync`, and each expects the error `E0277`. That a reflection handle cannot outlive its wrapper is shown by `compile_fail` doctests with the error `E0505` on `ProgramLayout`, `EntryPointLayout`, `VariableLayout`, `Variable`, `TypeLayout`, `Type`, and `Function`.

### 13.6. The Compile-and-Reflect Example

Example 1 of the architecture design is the binary target `compile-and-reflect` of the unpublished package `slang-rust-examples` at `examples/` (TOOL-3 of the tooling design), with its source at `examples/src/bin/compile-and-reflect.rs`. It takes the path of a Slang file and three optional flags:

- `--target`, the target format, which defaults to SPIR-V.
- `--entry`, one entry point to compile instead of every entry point that the module defines.
- `--search-path`, a directory to search for imported modules, which may be repeated.

It prints to standard output, for each entry point, its name, its stage, the size of its generated code, and its parameters with their types and bindings, and then the global parameters of the program. It prints the size of the code for every target, never the code.

It prints the diagnostics of a successful call to standard error. On a compile error, it prints Slang's diagnostics to standard error and exits with a failure status.

Its shaders are `examples/shaders/scale.slang`, with two compute entry points, and `examples/shaders/broken.slang`, which does not compile. Its tests are in the module `ffi` of the integration-test binary `examples/tests/examples/`, with the snapshot under `snapshots/` there. It parses its arguments with the standard library only.

It is an application, so it reports errors as `Box<dyn std::error::Error>` (Section 1.1 of the coding standard). It opts out of `clippy::print_stdout` and `clippy::print_stderr` at its crate root (Section 4.4 of the coding standard).

SLC-26. The examples package MUST have an integration test in a module named `ffi` that runs `compile-and-reflect` through the path in `CARGO_BIN_EXE_compile-and-reflect` on a fixture shader, asserts a successful exit, and compares its standard output with an `insta` snapshot. It MUST also have a second test that runs the example on a fixture with a compile error and asserts a failed exit and diagnostics on standard error.

The example MUST print nothing to standard output that differs between platforms, such as an absolute path. ARCH-21 requires an automated check of every example, and output that differs between platforms fails the snapshot in CI on two of the three platforms.

The test runs in the default tier, so CI runs it on Linux, Windows, and macOS, which is the check "Runs headless in CI" that Section 10 of the architecture design asks of example 1.

### 13.7. Continuous Integration

Every test tier needs Slang, because the crate links it through `slang-compiler-sys`. Every CI job that builds the default installs the Vulkan SDK of the version that the workflow records and puts its library directory on the loader path (SCS-35), and the vendored jobs run the tests of this crate with the feature `vendored` (SCS-62), so the crate needs nothing of its own in the workflow.

The doctests that call Slang are marked `no_run`, with the reason in their lead-in, because they need the shared library at run time on the dynamic route (Section 7.5 of the writing guide). `cargo test --doc` still links them against Slang, which the CI jobs provide. The documentation of the crate builds like any other build of it, with Slang, because docs.rs is not supported (Section 4.5 of the architecture design).

## 14. Crate Documentation

SLC-27. The crate-level documentation MUST contain the content of Section 7.4 of the writing guide, which includes these parts:

- The usage flow of Section 6.2 as its example, marked `no_run`.
- A `# Features` section that names the feature `vendored`, off by default, says that it links a Slang built from source statically and installs the loader of `slang-glslang-sys` on every global session (SLC-33, SLC-34), and links to the crate documentation of `slang-src` for what a vendored build needs.
- A `# Platform support` section with the platforms of Section 18.3.
- A link to `slang-compiler-sys` for how Slang is found.

It MUST also state these rules and facts, because a user reads the crate page first:

- The threading rule of Section 10.
- The parent rule of Section 5.2.
- The diagnostics shape of Section 6.8.
- The limits of a statically linked Slang without the loader (Section 6.3).
- What a default build and a vendored build need, and the shared folder of `slang-src` in the Cargo target directory, in a short paragraph that links to the crate documentation of `slang-compiler-sys` and `slang-src`, which state them in full (SCS-37 of the sys design, SRC-20 of `docs/design/slang-src.md`).
- That the crate is written and tested against the recorded Slang, and that another Slang is best effort (ARCH-31).
- The process-level inputs of Section 18.2.
- The behaviour of `catch_unwind` under `panic = "abort"`.
- In a paragraph that begins with "Aborts", the abort of the process when a C++ exception escapes Slang (Section 11.6).
- When the custom file system is added, the rule that a `FileSystem` implementation must not use the crate's objects, whose methods panic when it does (SLC-28), and the limits of a custom file system (Section 8.6).

A user who does not learn these rules there meets them as a surprising compile error, a lost warning, or a false sense of isolation.

Every public method that can call Slang, including the creation of a global session, can panic under rule 2 of SLC-28. So its API documentation has a `# Panics` section that states that condition, as Section 7.6 of the writing guide requires. A method that makes no call into Slang, `Clone`, and `Drop` do not panic for this reason and have no such section.

Every call into Slang can abort for the same reason (Section 11.6), and the crate documentation states that general case once. Some methods also state the abort in a paragraph of their body that begins with "Aborts", as Section 7.6 of the writing guide requires. These are `Module::entry_point_with_stage`, every `layout`, and the reflection methods of KB-2 of Section 3.12, for which an escape was observed.

No method gains such a paragraph later, because the mechanism is frozen (Section 11.6).

The reader of the API documentation knows Rust but may know nothing about Slang, shaders, or graphics (Section 7.1 of the writing guide). The documentation of each item defines on first use, in a short clause or a link, every term of this list that the item uses. A term that the item does not use is not defined there.

- shader
- Slang
- module
- entry point
- stage
- compute shader
- thread group
- global session
- session
- core module
- standard module
- target
- profile
- capability
- SPIR-V
- GLSL
- HLSL
- WGSL
- Metal Shading Language
- DXIL
- CUDA
- downstream compiler
- glslang
- component type
- composition
- specialization
- generic parameter
- Slang interface
- type conformance
- linking
- linked program
- blob
- diagnostics
- intermediate representation
- search path
- preprocessor macro
- reflection
- layout
- type layout
- variable layout
- parameter category
- layout unit
- front end
- reentrant call
- uniform data
- constant buffer
- binding
- binding range
- binding space
- descriptor set
- register
- semantic
- matrix layout
- row-major
- column-major
- scalar layout
- user attribute
- resource
- resource shape
- hot reload

## 15. Assumptions to Confirm

Each row is a statement that this design relies on and that neither a run nor a primary source established, or that rests on a reading of the implementation that no run has confirmed. A section that relies on one cites its identifier. The change in the last column confirms or corrects it, states the result in Section 3 and in the section that relies on it, and removes the row.

An identifier is never reused, and the next assumption takes CA-20.

| Identifier | Assumption | What depends on it | Where it is confirmed |
| --- | --- | --- | --- |
| CA-2 | Every fact that Section 3 marks (run) holds on Windows and macOS as on Linux. The facts that the `ffi` tests exercise are confirmed there, because CI runs them on both | Sections 3 and 5 to 11 | The `ffi` tests in the CI jobs for Windows and macOS, in each change that adds them |
| CA-4 | The value kind of each option whose kind neither the header nor the user guide states, and that Section 3.7 does not establish from the implementation, is the kind that `source/slang/slang-options.cpp` writes for it. Every typed option of Section 7.2 has a kind that the user guide or the header states | Sections 7.3 and 7.4 | By reading that file in the change that adds a typed setter for such an option |
| CA-9 | Slang accepts a Rust-implemented blob of size zero from `loadFile` as an empty file | Section 8.4 | The change that adds the custom file system (Section 8), by a test |
| CA-11 | Slang calls a custom file system only during a call into a session or an object created from it, on the thread of that call | SLC-18, Section 11.5 | The change that adds the custom file system (Section 8), by a test that records the calling thread |
| CA-15 | Releasing Slang objects of the same global session from inside a custom file system, during a load, leaves the load in progress unaffected | The deferral of releases of SLC-28, which the confirmation lifts | The change that adds the custom file system (Section 8), by the `ffi` test of CA-15 in Section 13.3 |

## 16. Open Questions

Each row is a question that this document leaves open. The owner in the third column answers it in the milestone of the last column, and the change that answers it removes the row. An identifier is never reused, and the next question takes CQ-17.

| Identifier | Question | Owner | Milestone |
| --- | --- | --- | --- |
| CQ-3 | Can the bound `Send + Sync` of `FileSystem` be relaxed while every wrapper stays on one thread, which CONC-6 would prefer (Section 8.3), given that tightening it again later would be a breaking change? | This document | Answered with the custom file system, before the trait is first released |
| CQ-5 | Will Slang add a `try` to the calls of Section 3.6 that have none, which are `getLayout`, `getEntryPointCode`, `specialize`, `findAndCheckEntryPoint`, and the reflection functions, or state which `SLANG_NO_THROW` methods can let a C++ exception escape? KB-1 of Section 3.12 is reported as [SLANG-14448]. The rows of Section 3.12 state which other defects are reported | This document, through an issue in the Slang repository | Not assigned. The question waits for an answer to [SLANG-14448] |
| CQ-7 | What does `check_target_support` return for SPIR-V and SPIR-V assembly on a statically linked Slang, with and without the loader of `slang-glslang-sys`? The crate documentation states that it is not established (Section 6.3) | This document, by a test under `test-vendored` | M7 |
| CQ-14 | The panic message of rule 2 of SLC-28 ends with "so a FileSystem implementation must not use the objects of this crate". Since SLC-41, the reentrant caller can also be the closure of `with_slang_call_guard` or a callback of another native library, such as slang-rhi, which the message does not name. The options are to reword the message so that it names any code that runs while the guard is raised, or to keep it. The message is published behaviour of the Slang call guard, which this document does not change without the owner | The owner of the project, by a decision | Not assigned |

## 17. Security Considerations

The threat model has five parts:

1. An application passes shader source, module names, file paths, search paths, preprocessor macros, IR bytes, and option text that an attacker controls to the crate. The attacker chooses their content but not the code of the application or of this crate. The crate treats that text as trusted input (Section 1.6), so an application that passes it accepts the residual risk below.
2. Once the custom file system of Section 8 exists, a user supplies one whose code may panic, fail, or return arbitrary bytes.
3. Slang reads process-level inputs that the crate does not control: the working directory, `PATH`, and the environment variables `SLANG_RECORD_LAYER` and `SLANG_RUN_SPIRV_VALIDATION` (Section 18.2).
4. Slang is a large C++ compiler that runs inside the application's process.
5. An agent introduces a defect into the unsafe code of the crate, which turns a misuse or a malformed input into undefined behaviour.

Unsafe code and foreign function interface (FFI) invariants. The crate relies on the native library being the Slang whose headers the build generated the bindings from, which SLC-5 checks at run time against the build information (ARCH-34), on the facts of Section 3, which hold for the recorded Slang, and on the assumptions of Section 15. Under the feature `vendored`, it also relies on the loader of `slang-glslang-sys`, a static object that it passes to Slang once per global session (SLC-34, SGL-10 of `docs/design/slang-glslang-sys.md`). A C++ exception that escapes Slang for the inputs of Section 3.12 is defined behaviour through the unwinding ABIs of the bindings, and stops the process in `abort_on_exception` (SLC-32).

The crate guarantees its callers that no sequence of calls to its safe API causes undefined behaviour, through the invariants of Section 11:

- One owning pointer type (SLC-2).
- Parent references (SLC-3).
- Borrowed reflection handles (SLC-19).
- Checks of every index, pointer, and session before a call (SLC-7, SLC-20).
- No foreign handle that crosses threads (SLC-21).
- No reentrant call, which panics before it reaches Slang, and no release during a call (SLC-28).
- An entry point count that the crate tracks exactly (Section 6.7).
- One guard around every call into Slang (SLC-32).

The deferral of releases rests on a reading of the implementation, and CA-15 names what can lift it. The raw escape functions and the raw option setters are `unsafe` and state their conditions (Sections 7.3 and 11.7).

Untrusted shader source and file paths. Malformed input returns an error, never a panic (ERR-5, SLC-23), except input that a defect of Slang mishandles, which can crash or abort the process (Section 3.12).

With the default file system, Slang can read any file that the process can read and that a module name, an `import`, or an `#include` reaches. It reaches files through an absolute path, a path relative to the importing file, or a search path, and a relative path reaches the working directory (Section 3.8).

A custom file system would control those reads. It would not control the reads of standard modules, the canonicalization of a path that exists on disk, the files that some options name, or the loading of downstream compilers (Section 8.6), so it is not a sandbox.

An application that compiles untrusted source runs the compiler in a separate process with restricted file access when it needs isolation. The raw option setters can make Slang write files, so an application never passes option names or values from an attacker to them.

Build scripts that run native builds. The crate has no build script. `slang-compiler-sys` links Slang, and under the feature `vendored`, `slang-src` clones it and `slang-glslang-sys` builds slang-glslang. Their design documents state their security considerations.

Dependencies. The crate depends only on `slang-compiler-sys`, and on `slang-glslang-sys` under the feature `vendored` (SLC-1). `insta` is a development dependency that runs only in tests, and cargo-deny checks its advisories, licences, and sources.

These attacks are out of scope:

- A malicious or compromised Slang library or Vulkan SDK runs with the full privileges of the application.
- A user's file system that returns attacker-controlled bytes is the same case as attacker-controlled source.
- A downstream compiler that Slang finds on `PATH` is a program that the user's environment chose to trust, and the crate cannot vet it.
- Attacks on the repository itself are a matter of access control.

The residual risk has five parts:

1. A memory-safety defect in Slang's parser, type checker, or code generator can be reached by an attacker's source, IR bytes, or option text. Source can make Slang use unbounded time or memory, which the crate does not limit. Some type names crash Slang's parser, and with it the process (Section 3.12, KB-3).
2. The soundness of the crate rests on the facts of Section 3, of which those read in the implementation can change when the recorded Slang moves and need not hold for another Slang, and on the assumptions of Section 15, which no tool verifies.

   Miri covers only the paths that the fake models. `check-slang-call-guard` checks that every call into Slang runs alone inside the closure of `abort_on_exception` (SLC-32). The parts that it cannot see depend on review (Section 11.6).
3. A shader from an untrusted source can abort the process on purpose, through the inputs of KB-1 and KB-2 of Section 3.12 (Section 11.6). This is a denial of service that an application cannot catch, so an application that compiles untrusted source and must survive such a shader runs the compiler in a separate process.

   The design accepts it (Section 1.6). The layout options set through `link_with_options` also make the generated code and the reflected layout disagree (Section 7.2), which can make an application place data where the code does not read it.
4. The record layer, when an environment variable switches it on, makes Slang write files and return proxy objects, and the crate does not detect it.
5. The rule of SLC-28 holds within one version of this crate (Section 10). Slang objects that other code in the process creates on the same thread, including another version of this crate, are outside it.

## 18. Operational Considerations

### 18.1. Cargo Features

The crate has one Cargo feature, `vendored`, off by default, which selects the vendored route of `slang-compiler-sys` and installs the loader of `slang-glslang-sys` (SLC-33, SLC-34). The examples package forwards the feature to each crate it depends on that has it, which are `slang-compiler`, `slang-slint`, `slango`, and `slango-macros`, so that a build of the examples with it links one statically built Slang (Section 19.1 of the architecture design). No recipe builds the examples with the feature.

### 18.2. Environment Variables

The crate reads no environment variable. This table lists the process-level inputs that Slang and the operating system read, which the crate documents and does not control (Section 3.10), with the default behaviour.

| Input | Read by | Default and behaviour |
| --- | --- | --- |
| `SLANG_RECORD_LAYER` | Slang, when a global session is created | Unset, so the record layer is off. When it switches the layer on, Slang returns recording proxies and writes files (Section 3.10) |
| `SLANG_RUN_SPIRV_VALIDATION` | Slang, when it generates SPIR-V directly | Unset, so Slang does not validate the SPIR-V. When it is `1`, Slang validates it, unless the option `SkipSPIRVValidation` is set (Section 3.7) |
| `PATH` | Slang, to find downstream compilers such as a C++ compiler for host targets | The process's value. A target that needs a missing program fails at code generation (Section 3.11) |
| The working directory | Slang, for relative paths (Section 3.8) | The process's working directory |
| `LD_LIBRARY_PATH`, `DYLD_LIBRARY_PATH`, or `PATH` on Windows | The dynamic loader of the operating system, before `main` | Without the SDK's library directory, the program does not start (Section 4.4 of the architecture design). A program on a statically linked Slang starts without it. With the feature `vendored` of this crate, the loader of `slang-glslang-sys` serves `slang-glslang`, so the SPIR-V does not depend on this input. Without the loader, Slang optimizes its SPIR-V only when the dynamic loader finds a `slang-glslang` shared library (Section 6.3) |

The variables that the build script of `slang-compiler-sys` reads are listed in Section 18.2 of the sys design.

### 18.3. Platforms and Minimum Supported Rust Version

The crate has the platforms of `slang-compiler-sys`. Its tested targets are x86_64 Linux, x86_64 Windows with the Microsoft toolchain, and aarch64 and x86_64 macOS, and every other 64-bit target is allowed, untested, and unsupported (Section 6 of the sys design). Every fact of Section 3 marked (run) was observed on x86_64 Linux, and the CI jobs on Windows and macOS confirm those that the `ffi` tests exercise (CA-2).

The crate needs no graphics backend. It uses the workspace's `rust-version`, which `check-msrv` verifies.

### 18.4. Failure Modes

This table lists the failure modes of the crate, the error kind that reports each, and the recovery. The installation of the loader of `slang-glslang-sys` under the feature `vendored` has no row, because it cannot fail (SLC-34).

| Failure | Reported as | Recovery |
| --- | --- | --- |
| The loaded library is not the Slang of the build information of `slang-compiler-sys` | `VersionMismatch`, with both build tags (SLC-5) | Make the dynamic loader find the library of the SDK that the build used |
| A target needs a downstream compiler that is missing | `Unsupported` from `check_target_support`, or the error of the code generation call, or a success with error wording (SLC-9). For SPIR-V on a statically linked Slang without the loader of `slang-glslang-sys`, the wording arrives only in the diagnostics of the first code generation in each global session (Section 6.3) | Install the SDK's optional libraries, enable the feature `vendored` of this crate for a statically linked Slang, or choose another target |
| An invalid setting of the session or a target | `InvalidArgument` or `NotFound` from `SessionBuilder::build` (SLC-6) | Correct the setting that the error names |
| A target whose options set `LanguageVersion`, `WarningsAsErrors`, `EnableWarning`, or `DisableWarning`, which the recorded Slang reads only from the session | `InvalidArgument` from `SessionBuilder::build`, with a text that names the target's position and the option (SLC-6) | Set the option in the options of the session |
| A position past the last target | `InvalidArgument` from `Session::target_index` | Use a position below `Session::target_count` |
| Shader source that does not compile, including code generation that fails when `entry_point_metadata` asks for it | `Compile`, with the diagnostics | Fix the source that the diagnostics name |
| A module or an included file that no search path holds | `Compile`, with the diagnostic `cannot open file` (Sections 3.4 and 6.5) | Correct the name or the search paths, and create a new session for a module |
| A module name whose earlier load in the session found no file | `NotFound`, with empty diagnostics and a text that names this cause (Section 6.5) | Create a new session (Section 8.5) |
| An entry point that `Module::entry_point` does not find, or a profile or capability that does not exist | `NotFound` | Correct the name |
| A module name loaded again with different source | `Compile` (Section 3.4) | Create a new session (Section 8.5) |
| An index, a string, an option name, or an object that the crate rejects | `InvalidArgument` | Correct the call |
| Text from Slang that is not UTF-8 | `InvalidUtf8` | Read the bytes through `as_raw` if needed |
| A value that the header of the build does not list, or a result code that the mapping of SLC-11 has no row for, named in the header or not, such as `SLANG_E_OUT_OF_MEMORY` or `SLANG_E_TIME_OUT` | `Unrecognized` | Report it with the input that caused it. A value that the header does not list indicates a library that differs from the headers of the build |
| A failure inside Slang without a reason, or a number from Slang that does not convert to the crate's type (SLC-12) | `Internal` | Report it with the input that caused it |
| A C++ exception that escapes Slang, such as for a type nested past Slang's limit of 128 levels in `Module::entry_point_with_stage` | An abort of the process, with the line of SLC-32 on standard error that names the Slang call, or without it when the program builds with `panic = "abort"` (Section 11.6) | Reduce the nesting of the types of the shader, or compile untrusted source in a separate process |
| Bytes passed to `load_module_from_ir` that are not a module of the Slang of the build | `NotFound`, with empty diagnostics and a text that names this cause and an earlier failed search (Section 6.5) | Serialize the module again with the Slang of the build, or create a new session |
| A type that does not implement the interface that `Session::type_conformance` names | `Internal`, because Slang gives no reason (Section 6.6) | Pass a type that implements the interface |
| An entry point position past `entry_point_count` | `InvalidArgument`, before any call into Slang (Section 6.7) | Use a position below `entry_point_count` |

The failure modes of a custom file system, which are its failures, its panics, and a reentrant call from it, arrive with it (SLC-18, Section 10).

### 18.5. Logs

The crate emits no logs, has no logging dependency, and starts no threads. Everything that a caller needs is in a return value or an error, and Slang delivers every message as diagnostics text that the crate returns (SLC-8). This answers Q-16 of the architecture design for this crate.

## 19. References

### 19.1. Normative References

- [RFC2119] Bradner, S., "Key words for use in RFCs to Indicate Requirement Levels", BCP 14, RFC 2119, March 1997, <https://www.rfc-editor.org/info/rfc2119>.
- [RFC8174] Leiba, B., "Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words", BCP 14, RFC 8174, May 2017, <https://www.rfc-editor.org/info/rfc8174>.

### 19.2. Informative References

- [RFC2945] The Rust project, "C-unwind ABI", RFC 2945, <https://rust-lang.github.io/rfcs/2945-c-unwind-abi.html>, read on 2026-11-10 and 2026-11-11.
- [RUST-REFERENCE] The Rust project, "The Rust Reference", the chapters on panic, functions, and external blocks, <https://doc.rust-lang.org/reference/>, read on 2026-11-10 and 2026-11-11.
- [RUST-STD] The Rust project, documentation of the standard library, the notes of `std::panic::catch_unwind` and the section on ABI compatibility of the primitive type `fn`, <https://doc.rust-lang.org/std/>, read on 2026-11-10 and 2026-11-11.
- [SLANG-14448] Issue 14448 of the shader-slang/slang repository on GitHub, filed on 2026-11-11, <https://github.com/shader-slang/slang/issues/14448>.
- [SLANG-15056] Issue 15056 of the shader-slang/slang repository on GitHub, <https://github.com/shader-slang/slang/issues/15056>, with the project's comment, <https://github.com/shader-slang/slang/issues/15056#issuecomment-8014601166>.
- [SLANG-15379] Issue 15379 of the shader-slang/slang repository on GitHub, "TypeLayoutReflection::findFieldIndexByName crashes on a struct with a base struct, such as TextureFootprint2D", filed on 2026-12-24, <https://github.com/shader-slang/slang/issues/15379>.
- [SLANG-15380] Issue 15380 of the shader-slang/slang repository on GitHub, "bwd_diff silently gives a wrong gradient for a while loop left early by return or break", filed on 2026-12-24, <https://github.com/shader-slang/slang/issues/15380>.
- [SLANG-6344] Issue 6344 of the shader-slang/slang repository on GitHub, "Access violation when releasing a GlobalSession before other sessions", <https://github.com/shader-slang/slang/issues/6344>.
- [SLANG-6480] Issue 6480 of the shader-slang/slang repository on GitHub, "Make sure that IGlobalSession can be released before ISession", <https://github.com/shader-slang/slang/issues/6480>.
- [SLANG-RS-26] "Objects must outlive Session?", issue 26 of the FloatyMonkey/slang-rs repository on GitHub, <https://github.com/FloatyMonkey/slang-rs/issues/26>.
- [SLANG-UG] The Slang project, "Slang User's Guide", `docs/user-guide/` at commit `2cce5d213fa58ffe76336bd99a29a209e4ad1843`, including the chapters `08-compiling.md` and `09-reflection.md`, <https://github.com/shader-slang/slang/tree/2cce5d213fa58ffe76336bd99a29a209e4ad1843/docs/user-guide>.

## Appendix A. Requirement Summary

This table lists every labelled requirement of this document with a one-line summary.

| Label | Section | Summary |
| --- | --- | --- |
| SLC-1 | 4.1 | The crate depends only on `slang-compiler-sys`, and optionally on `slang-glslang-sys`, and on no graphics crate. |
| SLC-2 | 5.1 | One crate-private owning interface pointer type does all `addRef` and `release`, through the generated thunks, with the deferral of SLC-28. |
| SLC-3 | 5.2 | Each wrapper holds its parent, declared after its own pointer. |
| SLC-4 | 5.4 | Each wrapper has `from_raw`, `into_raw`, and `as_raw`, `into_raw` of a wrapper with a parent returns the parent with the pointer, `from_raw` takes the parent back and states the conditions of Section 11.7, and a wrapper that checks data at adoption may have a fallible `from_raw`. |
| SLC-5 | 6.3 | Creating a global session reads the build tag through `spGetBuildTagString` and compares it with `BUILD_INFO.slang_build_tag` before it creates anything, and fails with `VersionMismatch` on a difference. |
| SLC-6 | 6.4 | `SessionBuilder::build` checks every setting before it creates anything, and rejects a missing target, a session-only option in a target's options, NUL bytes, non-UTF-8 paths, lengths that do not fit, and unknown profiles and capabilities. |
| SLC-7 | 6.6 | Every method that takes a wrapper or a reflection handle as an argument rejects one from another session before any Slang call. |
| SLC-8 | 6.8 | Every diagnostics output is passed and read, and its text is returned in the error or in `Compiled`. |
| SLC-9 | 6.8 | The result code alone decides success, whatever the diagnostics say. |
| SLC-10 | 6.9 | One `Error` in the shape of ERR-1, `Send`, `Sync`, and `'static`, with no `-sys` type. |
| SLC-11 | 6.9 | One private function maps every failure signal to an `ErrorKind` by the table of Section 6.9. |
| SLC-12 | 6.10 | `usize` for counts and positions, `LayoutUnits` for sizes and offsets, `BindingSpace` and `BindingIndex` over `u64` for binding spaces and numbers, in an `Option` where Slang can return a sentinel, `TargetIndex` for targets, with checked conversions from Slang and of every length passed to Slang. |
| SLC-13 | 6.10 | Size sentinels are returned as `LayoutSize::Unbounded` or `LayoutSize::Unknown`, and as `None` for a binding space or number, never as numbers. |
| SLC-14 | 6.10 | Enumerations are `#[non_exhaustive]` and converted by explicit `match` in crate-private functions, fallibly from Slang, never by a cast and never through a public trait. |
| SLC-15 | 6.11 | Strings go to Slang as `CString` values that outlive the call, and an interior NUL is `InvalidArgument`. |
| SLC-16 | 7.3 | The raw option setters are `unsafe`, and every string field passed to Slang is non-null. |
| SLC-17 | 8.4 | The file system and the Rust-owned blob are Rust-implemented COM objects, the blob answers only `ISlangUnknown` and `ISlangBlob`, and a missing file is exactly `SLANG_E_NOT_FOUND`. Deferred with the custom file system. |
| SLC-18 | 8.4 | A panic in user code is caught, recorded as text, fails the call, and poisons the session with kind `FileSystem`, which the custom file system adds. Deferred with the custom file system. |
| SLC-19 | 9.1 | Reflection handles are `Copy`, borrow their wrapper, are neither `Send` nor `Sync`, and know their session. |
| SLC-20 | 9.4 | Reflection checks indexes and nulls before and after every call and never passes null. |
| SLC-21 | 10 | No wrapper, builder holding a wrapper, reflection handle, or iterator is `Send` or `Sync`. |
| SLC-22 | 10 | The error, diagnostics, option, target, index, value enumeration, and value newtype and record types are `Send` and `Sync`, with assertion tests, and the enumerations of borrows are neither. |
| SLC-23 | 13.1 | Failure tests assert the documented kind, and every new operation gets failure-path tests in the same change. |
| SLC-24 | 13.3 | No further `ffi` tests search for inputs that let an exception escape Slang, and the existing ones stay until the mechanism of Section 11.6 is removed. |
| SLC-25 | 13.4 | A Miri fake models borrowed returns, `link` returning its input, failed `specialize`, and diagnostics. |
| SLC-26 | 13.6 | The example has `ffi` tests for success with a snapshot and for a compile error, and platform-independent output. |
| SLC-27 | 14 | The crate documentation has the content of Section 7.4 of the writing guide and the rules of this design. |
| SLC-28 | 10 | A per-thread Slang call guard: a method that would call Slang while it is raised panics, and releases wait until it falls back to zero, or leak when the thread exits. |
| SLC-30 | 7.4 | A user does not set, through the raw setters, options that write output outside the diagnostics or that serve only Slang's command line or build. |
| SLC-31 | 7.2 | `SessionBuilder::build` fills three fields of each `TargetDesc` and the direct-SPIR-V bit of its `flags` from the target's options, else the session's, else the default, each read as Slang reads it. |
| SLC-32 | 11.6 | Every call into Slang runs inside `abort_on_exception`, the innermost frame around one call, which aborts the process with one line on standard error when a C++ exception reaches it. `check-slang-call-guard` enforces where each call sits, and what the closure captures stays a judgement rule. The mechanism is frozen. |
| SLC-33 | 4.1 | One Cargo feature, `vendored`, off by default, which enables `vendored` of `slang-compiler-sys` and the dependency `slang-glslang-sys`. |
| SLC-34 | 6.3 | With `vendored`, every global session that the crate creates gets the loader of `slang-glslang-sys` through the guarded thunk of `setSharedLibraryLoader` before it is returned, and without it the crate never calls that thunk. |
| SLC-35 | 9.6 | `ProgramLayout` finds functions by name, also in a type, and `Function` lists its overloads. |
| SLC-36 | 9.6 | `Function` reads its user attributes, and `Function` and `Variable` report a modifier through `has_modifier` and `ModifierId`. |
| SLC-37 | 9.6 | The handle `Generic` with its parameters, constraints, inner kind, concrete values, and specializations, with each parameter checked against the generic. |
| SLC-38 | 9.6 | `Function::specialize_with_arg_types` checks the session of each type and the length, and returns `None` for no match. |
| SLC-39 | 6.7 | `Metadata::cooperative_types` borrows the metadata through `castAs` and returns the four lists of records of `ICooperativeTypesMetadata`. |
| SLC-40 | 9.7 | `Module`, `EntryPoint`, `ComponentType`, `TypeConformance`, and `LinkedProgram` return their session through `session`. |
| SLC-41 | 9.7 | `with_slang_call_guard` raises the Slang call guard of the thread around a call into Slang through another library. |
| SLC-42 | 6.10 | `CompileTarget` offers `Ptx` and `ShaderHostCallable`, documented with the downstream compiler that each needs. |
| SLC-43 | 7.2 | `CompilerOptions::downstream_args` adds the option `DownstreamArgs` with the name of a downstream compiler and its arguments, one per item and each followed by a newline, and a newline in an argument fails with `InvalidArgument`. |
| SLC-44 | 9.6 | The handle `Decl` gives the declaration of a function or a module, its parent, and its kind, and compares by identity. |
| SLC-45 | 6.6 | `ComponentType::rename_entry_point` fails with `InvalidArgument` before the call without exactly one entry point or with a NUL byte in the name. |
| SLC-65 | 6.7 | `Metadata::uses_bindless_resource_heap` reports through `castAs` whether the generated code uses the bindless heap, or `None` when the metadata does not report it. |
