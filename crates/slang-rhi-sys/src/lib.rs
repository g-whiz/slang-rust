//! slang-rhi, the render hardware interface of Slang, built from source and
//! linked statically.
//!
//! slang-rhi is the C++ library of the Slang source tree that gives one API
//! over several graphics and compute APIs. This crate builds it with its
//! Vulkan backend on Linux and its Direct3D 12 backend on Windows from the
//! Slang source tree that `slang-src` clones, and links it into the program,
//! together with the Slang that `slang-compiler-sys` builds from the same tree
//! with its feature `vendored`. Slang and slang-rhi therefore always come from
//! one Slang commit, and the crate never uses the Slang of a Vulkan SDK.
//! With its features, it also builds the CUDA backend of slang-rhi, with
//! OptiX for ray tracing, and its CPU backend, as the section
//! [Features](#features) states.
//!
//! The crate holds the raw bindings of slang-rhi, which its build script
//! generates in every build from the headers of the slang-rhi that it links,
//! with the binding generator `slang-bindgen` and libclang. They are
//! `unsafe` and follow the C++ API one to one, so a program calls them only
//! under the contract of the section [Safety](#safety).
//!
//! Most programs use the crate `slang-rhi` instead, which wraps the bindings in
//! a safe interface for compute dispatches, draws, and ray tracing, and call
//! these bindings only for what it does not cover. The documentation of slang-rhi, at
//! <https://github.com/shader-slang/slang-rhi>, gives the meaning of each
//! item.
//!
//! # The bindings
//!
//! The bindings keep the names of the slang-rhi headers. Each interface of
//! slang-rhi, such as [`IDevice`], is a struct whose only field is its vtable
//! pointer, with a vtable struct such as [`IDeviceVtbl`] and one associated
//! function for each method, own and inherited, which takes the interface
//! pointer as its first argument. Each interface with a UUID implements the
//! trait `Interface` of `slang-compiler-sys`. [`IAdapter`],
//! [`IDebugCallback`], and [`IRHI`] have no UUID and no base, so their vtable
//! starts with their first method and they implement no trait.
//!
//! Every item of the Slang headers that the bindings use, such as
//! `ISlangUnknown`, `ISlangBlob`, `SlangResult`, and the interfaces of a
//! global session, is the item of `slang-compiler-sys`, so a pointer passes
//! between the two crates without a cast.
//!
//! This crate re-exports that crate as [`slang_compiler_sys`], so a program
//! that names one of those items, such as to implement an interface, to call
//! a method of `ISlangUnknown`, or to pass a global session, needs no
//! dependency of its own:
//!
//! ```
//! use slang_rhi_sys::slang_compiler_sys::SlangResult;
//!
//! let result: SlangResult = slang_rhi_sys::Result::SLANG_OK;
//! assert_eq!(result, SlangResult::SLANG_OK);
//! ```
//!
//! A program that also depends on `slang-compiler-sys` itself requires exactly
//! the version of this crate. With another version, Cargo stops the build,
//! because both versions declare `links = "slang-compiler"`.
//!
//! The bindings keep the header's aliases [`Result`], which is `SlangResult`,
//! [`Size`], and [`Offset`], so do not import them with
//! `use slang_rhi_sys::*;`. Such an import shadows [`std::result::Result`],
//! and every `Result<T, E>` in the module then fails to compile with an error
//! that does not name the cause. Import the items by name, or name them
//! through the crate, such as `slang_rhi_sys::Result`.
//!
//! The bindings differ from the headers in these places:
//!
//! - Virtual methods that share a name get one Rust name each. The first
//!   declared keeps the C++ name, and the later one gets a suffix, such as
//!   [`IDevice::readBuffer_blob`] next to [`IDevice::readBuffer`]. Their
//!   fields in the vtable struct follow the vtable of the target: in
//!   declaration order on Linux, and in reverse declaration order on Windows,
//!   where the Microsoft C++ ABI places a run of such methods in reverse.
//! - A virtual method that takes or returns a struct by value keeps its place
//!   in the vtable struct as a field of type `*const c_void` with the name of
//!   the method, and has no associated function, because the calling
//!   convention of a struct passed by value differs between platforms. Such
//!   methods include [`IRHI`]'s `setDebugLayerOptions` and
//!   `getDebugLayerOptions` and [`ICommandEncoder`]'s `clearBuffer`.
//! - Some of these methods keep that field and also have an associated
//!   function, which calls a C++ wrapper function that the build compiles with
//!   the compiler of slang-rhi, so that this compiler decides how the struct
//!   is passed. The name of the foreign function of a wrapper is
//!   `slang_rhi_sys_`, the interface, `_`, and the method, such as
//!   `slang_rhi_sys_IAccelerationStructure_getHandle`. These methods are:
//!   - [`ICommandEncoder::buildAccelerationStructure`] and
//!     [`ICommandEncoder::buildMicromap`], which take the scratch buffer as a
//!     pointer to a [`BufferOffsetPair`].
//!   - [`IAccelerationStructure::getHandle`], which writes the handle through
//!     a last parameter `out` and returns nothing.
//!   - [`ICommandEncoder::uploadTextureData`], which takes the subresources,
//!     the offset, and the extent as pointers to a [`SubresourceRange`], an
//!     [`Offset3D`], and an [`Extent3D`].
//!   - [`ICommandEncoder::setTextureState`], which takes the subresources as a
//!     pointer to a [`SubresourceRange`].
//!   - [`IBuffer::getDescriptorHandle`], which takes the range as a pointer to
//!     a [`BufferRange`].
//!   - [`IComputePassEncoder::dispatchComputeIndirect`], which takes the
//!     argument buffer as a pointer to a [`BufferOffsetPair`].
//!   - [`IRenderPassEncoder::drawIndirect`] and
//!     [`IRenderPassEncoder::drawIndexedIndirect`], which take the argument
//!     buffer and the count buffer as pointers to a [`BufferOffsetPair`] each.
//! - A field of type `Slang::ComPtr<T>`, which [`Binding`] has, is a field of
//!   type `*mut T`.
//! - Each struct with default member initializers implements [`Default`]
//!   with the values of the header, and gives each field without an
//!   initializer zero, which is the value of the C++ value-initialization
//!   `T{}` and not the indeterminate value of `T t;`. A field whose
//!   initializer names the pointer constant [`kInvalidCUDAStream`], such as
//!   that of [`SubmitDesc`] and [`HeapAllocDesc`], gets that constant.
//! - The structs whose default the generator cannot reproduce have no
//!   `Default`. These are [`TextureDesc`], [`TextureViewDesc`],
//!   [`SamplerDesc`], [`ClearValue`], and [`RenderPassColorAttachment`],
//!   whose default member initializers include a list in braces or a
//!   constant of a struct type. A caller states every field, and the
//!   documentation of each of their fields gives its C++ default member
//!   initializer. A struct that holds one of them by value has no `Default`
//!   either.
//! - [`kInvalidCUDAStream`] is a pointer constant with the address that the
//!   header gives it.
//! - The headers' inline C++ helpers, their operators on flag enumerations,
//!   and their constants of struct types, such as `kEntireBuffer`, have no
//!   binding. Neither do the structs with bit-fields, such as `FormatInfo`,
//!   and the classes `AdapterList` and `DeviceScope`. A struct without a
//!   binding that a binding uses through a pointer is an opaque type.
//!
//! The functions [`rhiGetInstance`] and [`rhiDestroyInstance`] are the only C
//! functions of slang-rhi. The wrapper functions are the only other foreign
//! functions of the bindings.
//!
//! # What the build does
//!
//! The build script runs `cmake` with the Ninja generator on a wrapper
//! project of the crate, which adds slang-rhi from the source tree and builds
//! three static libraries outside the tree:
//!
//! - `slang-rhi`, the library with its Vulkan backend on Linux and its
//!   Direct3D 12 backend on Windows, and with the CUDA, OptiX, and CPU
//!   backends that the Cargo features of the crate turn on.
//! - On Linux, `slang-rhi-vma`, the Vulkan Memory Allocator, and on Windows,
//!   `slang-rhi-d3d12ma`, the Direct3D 12 Memory Allocator.
//! - `slang-rhi-resources`, the files that slang-rhi embeds.
//!
//! It also builds the library `slang-rhi-sys-wrappers` from the C++ wrapper
//! functions that the generator writes, with the compiler and the settings of
//! slang-rhi, and the library `slang-rhi-sys-abi-probe` from a C++ file that
//! the generator writes. The compiler that builds slang-rhi checks in it the
//! size, the alignment, and every field offset of each struct of the bindings
//! and the size of each enumeration, and the file records the offset of every
//! vtable slot, which the tests of the crate compare with the bindings. A
//! disagreement of a struct stops the build. Only the tests link this
//! library.
//!
//! The build links `slang-rhi-sys-wrappers` and then the first three
//! libraries in that order, because the wrapper functions call slang-rhi. On
//! Linux, it follows them with the C++ standard library `stdc++` and the system
//! libraries `dl` and `pthread`. On Windows, the runtime library that the
//! target feature `crt-static` selects provides the C++ standard library, and
//! `slang-compiler-sys` links the system libraries. slang-rhi loads the
//! Vulkan loader `libvulkan.so.1`, or `d3d12.dll` and DXGI on Windows, when
//! it creates a device, so the build links no graphics library.
//!
//! The build reaches no network. It turns off every download that the build
//! files of slang-rhi make by default, such as that of a prebuilt Slang, of
//! the DirectX Shader Compiler, of the Agility SDK, and of NVAPI, and takes
//! the Vulkan headers from the directory `external/vulkan` of the source
//! tree. On Windows, it gives the build of slang-rhi an empty directory in
//! place of `WinPixEventRuntime`, the runtime of the markers of the PIX tool,
//! which slang-rhi loads at run time only when the program provides it, so
//! the markers are not available. On Windows, the build finds the Microsoft
//! C++ compiler `cl.exe` as `slang-compiler-sys` does, so it needs no
//! developer command prompt, and takes the Direct3D 12 headers from the
//! Windows SDK of that toolchain.
//!
//! slang-rhi treats every compiler warning of its own sources as
//! an error, and the wrapper project turns that off, so that a compiler that
//! slang-rhi was never tested with does not stop the build. The warnings stay
//! in the log of the build.
//!
//! A build needs everything that a vendored build of `slang-compiler-sys`
//! needs, including libclang, with which it generates the bindings, which the
//! [documentation of slang-src](https://g-whiz.github.io/slang-rust/slang_src/#what-a-vendored-build-needs)
//! lists. On Windows, it also needs an installation of Visual Studio or its
//! Build Tools with the C++ tools and a Windows SDK. The first build in a
//! Cargo target directory clones Slang and builds Slang and slang-rhi from
//! source, which takes minutes.
//!
//! # The shared folder
//!
//! The build keeps the five libraries and the header `slang-rhi-config.h`
//! that the configure step writes in the directory `slang-rhi-sys` of the
//! shared folder, which is the directory `slang-src` in the Cargo target
//! directory that the
//! [documentation of slang-src](https://g-whiz.github.io/slang-rust/slang_src/#the-shared-folder)
//! describes. A later build with the same Slang commit, target, compiler,
//! version of `cmake`, compiler settings, Cargo features, configured header,
//! ABI probe, and wrapper functions uses them without building again, and
//! each combination of the features keeps libraries of its own. Every build
//! runs the configure step and the binding generator before it looks for them,
//! because the ABI probe and the wrapper functions that the generator writes
//! are inputs. Removing the folder, or any directory in it, is safe whenever
//! no build runs.
//!
//! # Failures
//!
//! When a program of the build cannot start, the build stops with an error
//! that starts with "cannot start" and says that the build needs `cmake`
//! 3.22 or later, Ninja, and a C++20 compiler or, on Windows, the Microsoft
//! C++ compiler with the Windows SDK. On Windows, when no `cl.exe` is found, the error starts with
//! "cannot find the Microsoft C++ compiler cl.exe" and says where the build
//! script looked. When the configure or build step fails, the error names the
//! command and the log `build.log` in the output directory of the build script, and
//! ends with the last 40 lines of that log.
//!
//! When the binding generator fails, the build stops with an error that
//! starts with "cannot generate the slang-rhi bindings from" and holds the
//! error of the generator. Without libclang, the error ends with the advice
//! to install libclang or set `LIBCLANG_PATH` to the directory that holds it.
//!
//! # Third-party code in a program
//!
//! A program built with this crate contains, besides slang-rhi and Slang,
//! code of these projects, which the build compiles from the source tree of
//! Slang:
//!
//! - On Linux, the Vulkan Memory Allocator, and on Windows, the Direct3D 12
//!   Memory Allocator. Each is under the MIT licence, with the copyright
//!   notice of Advanced Micro Devices, Inc. at the top of its header.
//! - The runtime of `CMakeRC`, the `cmake` module that embeds files in
//!   slang-rhi, which the build generates from that module. The copy of the
//!   module in slang-rhi holds no licence text. Its upstream project,
//!   `vector-of-bool/cmrc`, is under the MIT licence, with the copyright
//!   notice "Copyright (c) 2017 vector-of-bool".
//! - `OffsetAllocator` of Sebastian Aaltonen, which slang-rhi includes in its
//!   own sources, under the MIT licence, with the copyright notice
//!   "(C) Sebastian Aaltonen 2023".
//!
//! The MIT licence requires that its copyright notice and its permission
//! notice be included in all copies or substantial portions of the software.
//! A program that ships a binary built with this crate carries, for each of
//! these projects, its copyright notice and the permission notice of the MIT
//! licence. The package of this crate holds none of this code and none of
//! these texts.
//!
//! # The OptiX headers
//!
//! A build with the feature `optix` compiles OptiX into slang-rhi from the
//! headers of the OptiX SDK that the directory `external/optix-dev` of the
//! source tree holds, and links the object code into the program. That code
//! comes from `optix.h`, which its header marks as proprietary to NVIDIA and
//! whose use it prohibits without a licence agreement with NVIDIA, and from
//! `optix_stubs.h` and `optix_function_table_definition.h`, which are under
//! the `BSD-3-Clause` licence. The directory holds that agreement, the NVIDIA
//! Software Developer Kits, Samples and Tools License Agreement, in the file
//! `external/optix-dev/LICENSE.txt` of the clone in the shared folder. A
//! program built with `optix` therefore takes on its terms. The agreement
//! permits the software to run only on the hardware that NVIDIA specifies as
//! supported, and to be distributed only in binary form inside a product, and
//! it requires a distributor to bind each recipient by an enforceable
//! agreement to terms consistent with its own.
//!
//! The agreement names itself the DesignWorks agreement in its last line, and
//! the file `license_info.txt` beside it places the OptiX headers under it. Its
//! clause headed Notification requires a licensee to notify NVIDIA, through the
//! web form at <https://developer.nvidia.com/sw-notification>, before it uses
//! the NVIDIA DesignWorks Licensed Software in a commercial application,
//! including a plug-in to one, and it counts a failure to notify as a material
//! breach. A commercial program built with `optix` therefore takes on this
//! notification as well. This section states facts and is not legal advice.
//!
//! A build with `cuda` without `optix`, or with `cpu`, compiles no NVIDIA
//! header and no third-party code beyond that of the section on third-party
//! code in a program. Every clone of the source tree holds the OptiX headers,
//! and only a build with `optix` compiles them. The package of this crate
//! holds none of them.
//!
//! # Safety
//!
//! Every associated function of an interface and every foreign function of
//! this crate is `unsafe`, and none has a safety section of its own, because
//! the slang-rhi headers state no contract for each function. This contract
//! applies to all of them, and a call that breaks any part of it is undefined
//! behaviour:
//!
//! - Every pointer that the caller passes is valid for the access that the
//!   C++ signature implies, and every interface pointer points to a live
//!   object that implements the interface of its type.
//! - The caller meets the contract that slang-rhi documents for the function,
//!   such as which pointers may be null and who releases each object that the
//!   function returns.
//! - A pointer that a method returns without adding a reference is used only
//!   while its owner keeps it valid and is never released. These are the
//!   adapter of [`IRHI::getAdapter`], which stays valid until
//!   [`rhiDestroyInstance`], the pass encoder of
//!   [`ICommandEncoder::beginComputePass`] and of the other methods that begin
//!   a pass, which lives as long as its command encoder, and the root shader
//!   object that `bindPipeline` returns, which lives until the next
//!   `bindPipeline` of the pass or until the encoder is freed.
//! - Each object that a field of type `*mut T` of [`Binding`] names stays
//!   alive through a reference that the caller owns until the call that takes
//!   the struct returns, because slang-rhi adds its own references while Rust
//!   runs no C++ constructor or destructor of the struct.
//! - [`rhiDestroyInstance`] is never called while a device lives, because
//!   slang-rhi then aborts the process.
//! - Each shader that a call runs accesses only memory that the program lets it
//!   use. slang-rhi checks no access of a shader, and on the CPU a shader is
//!   native code of the process.
//! - No object is used from two threads at once, unless slang-rhi documents
//!   that the object allows it, which it does only for an [`IDebugCallback`]
//!   and an [`ITaskPool`].
//!
//! The associated functions [`ICommandEncoder::buildAccelerationStructure`],
//! [`ICommandEncoder::buildMicromap`],
//! [`IAccelerationStructure::getHandle`],
//! [`ICommandEncoder::uploadTextureData`],
//! [`ICommandEncoder::setTextureState`], [`IBuffer::getDescriptorHandle`],
//! [`IComputePassEncoder::dispatchComputeIndirect`],
//! [`IRenderPassEncoder::drawIndirect`], and
//! [`IRenderPassEncoder::drawIndexedIndirect`] call a C++ wrapper function
//! instead of the vtable. Each takes or returns a struct through a pointer to
//! it, and every condition of this contract applies to them and to the wrapper
//! functions as to every other function.
//! A wrapper function adds no reference to any object and releases none.
//!
//! slang-rhi is written in C++ and calls Slang and the C++ standard library,
//! through which a C++ exception can escape. Every foreign function of this
//! crate is therefore declared with the ABI `"C-unwind"`, and every vtable
//! entry with `"system-unwind"`, which name the same calling conventions as
//! `"C"` and `"system"`. With these declarations, an exception that escapes
//! a call is not undefined behaviour. It unwinds through the caller's Rust
//! frames or aborts the process, as the documentation of `slang-compiler-sys`
//! describes for Slang. The type of a callback that slang-rhi calls keeps the
//! ABI `"C"`, so a panic in a callback aborts the process instead of
//! unwinding into slang-rhi. The two function pointers that
//! [`ITaskPool::submitTask`] receives, `func` and `payloadDeleter`, are the
//! other way round: they are functions of slang-rhi that the task pool calls,
//! so their type has the ABI `"C-unwind"`. Each wrapper function is
//! `noexcept`, so a C++ exception that escapes slang-rhi inside it ends the
//! process through `std::terminate` instead of reaching Rust, although its
//! declaration keeps the ABI `"C-unwind"` of every foreign function.
//!
//! A program that implements [`IDebugCallback`] in Rust fills an
//! [`IDebugCallbackVtbl`] with its own `handleMessage` and follows these
//! rules:
//!
//! - It defines `handleMessage` with the non-unwinding ABI, as
//!   `unsafe extern "system" fn`, so that a panic in it aborts the process at
//!   the boundary instead of unwinding into slang-rhi.
//! - It stores the function in the field, whose type is
//!   `unsafe extern "system-unwind" fn`, through a conversion of the function
//!   pointer, such as [`std::mem::transmute`] with both function pointer
//!   types written out. The documentation of the [`fn`](primitive@fn) type in
//!   the standard library makes the conversion well-defined. A vtable in a
//!   `static` needs the conversion in a `const fn`.
//! - The function tolerates calls from several threads at once, and it reads
//!   the message only during the call, because slang-rhi keeps the message
//!   valid only for that long.
//! - The callback object stays alive and at the same address for as long as
//!   a device that names it lives.
//!
//! A program that implements [`ITaskPool`] in Rust, to install it with
//! [`IRHI::setTaskPool`], follows these rules:
//!
//! - It defines each function of its [`ITaskPoolVtbl`] with the non-unwinding
//!   ABI, as `unsafe extern "system" fn`, and stores it in its
//!   `"system-unwind"` field through a conversion of the function pointer, as
//!   for [`IDebugCallback`], so that a panic in it aborts the process at the
//!   boundary instead of unwinding into slang-rhi.
//! - It calls the `func` and `payloadDeleter` that `submitTask` receives
//!   through their `"C-unwind"` type, so that a C++ exception from them is not
//!   undefined behaviour. Such an exception unwinds into the task pool's own
//!   Rust frames, and if it reaches a function of the vtable, the
//!   non-unwinding ABI of that function aborts the process.
//! - It tolerates calls from several threads at once, as slang-rhi documents
//!   for a task pool.
//!
//! The generated code implements neither `Send` nor `Sync` for any type, and
//! the raw pointers of every interface struct make it neither.
//!
//! # The CUDA and CPU devices
//!
//! A CUDA device needs the NVIDIA driver and the CUDA toolkit with NVRTC and
//! its headers. Ray tracing on a CUDA device needs the
//! directory of the OptiX headers, such as `external/optix-dev/include` of the
//! clone, which a program passes to NVRTC with the Slang compiler option
//! `DownstreamArgs`, as the arguments `nvrtc` and `-I` followed by the
//! directory. A CPU device needs `g++` on `PATH` on Linux, or on Windows an
//! installation of Visual Studio that Slang finds.
//!
//! # Features
//!
//! Each feature adds a backend of slang-rhi beside Vulkan on Linux and
//! Direct3D 12 on Windows, which stay the backends of their platforms. All
//! three are off by default, and a build with any of them needs nothing more
//! than a build without them.
//!
//! - `cuda`: The CUDA backend. slang-rhi loads the CUDA driver and NVRTC, the
//!   run-time compiler of the CUDA toolkit, when it creates a device, so the
//!   build needs no CUDA toolkit.
//! - `optix`: OptiX 9.0 on the CUDA backend, the ray tracing of slang-rhi on a
//!   CUDA device. It turns on `cuda` and links code from the OptiX headers
//!   into the program. The section on the OptiX headers states their licence
//!   terms.
//! - `cpu`: The CPU backend, which runs kernels as code that a C++ compiler
//!   builds for the host.
//!
//! The section on the CUDA and CPU devices states what the devices of these
//! backends need when a program runs.
//!
//! # Platform support
//!
//! The crate builds for Linux with the GNU C library, with the Vulkan backend
//! of slang-rhi, and for `x86_64` Windows with the Microsoft toolchain, with
//! its Direct3D 12 backend, on a host of the target. On every other target,
//! including macOS, the crate has no dependencies, and its build stops at once
//! with an error that names the target, before anything is cloned or built.
//!
//! A cross-compilation between two supported targets keeps the dependencies,
//! so the build of `slang-src` clones Slang first, and the build of
//! `slang-compiler-sys` then stops with its own error that it cannot
//! cross-compile. When it gets that far, the build of this crate stops with
//! an error that names both triples. The crate is tested on `x86_64` Linux
//! and on `x86_64` Windows with WARP, the software adapter of Direct3D 12, and
//! another architecture of Linux with the GNU C library is untested. The
//! features build on both supported targets, and a CUDA device has run only
//! on `x86_64` Linux.
//!
//! On Linux, a program that creates a device needs the Vulkan loader
//! `libvulkan.so.1` and a Vulkan driver at run time, such as lavapipe, the
//! software driver of Mesa.
//!
//! On Windows, slang-rhi compiles every shader for a device of shader model
//! 6 or later, which WARP is, to DXIL through Slang, which loads
//! `dxcompiler.dll` of the DirectX Shader Compiler at run time. The build
//! neither downloads nor bundles it, so a program that creates a pipeline
//! needs `dxcompiler.dll` on its `PATH` or beside its executable, and
//! providing it is the responsibility of the program. The Windows SDK ships
//! it in its `bin` directory. Without it, the creation of a pipeline fails,
//! and the debug callback receives the messages `failed to load downstream
//! compiler 'dxc'` and `pass-through compiler not found`.
//!
//! # Stability
//!
//! The bindings are not stable. The build generates them from the headers of
//! slang-rhi in the Slang source tree, so they change when a minor release of
//! this crate moves to another Slang. The same holds for the items of the
//! re-exported crate [`slang_compiler_sys`], except those that its
//! documentation names as stable.
//!
//! The names and meanings of the Cargo features follow [Semantic
//! Versioning](https://semver.org/). A minor release can raise the minimum
//! supported Rust version, and a patch release does not.
//!
//! All crates of the slang-rust project share one version and require each
//! other at exactly that version. A program that depends on several of them
//! keeps them at the same version and updates them together.
//!
//! # Changes from 0.2.0-alpha.1
//!
//! This section describes the release `1.0.0`.
//!
//! The bindings follow a newer slang-rhi than those of the published release
//! `0.2.0-alpha.1`. Check code that uses the bindings for these changes:
//!
//! - Structs gained fields, so a struct expression that names every field no
//!   longer compiles:
//!   - [`BufferDesc`] and [`TextureDesc`] gained `heap` and `heapOffset`.
//!   - [`DeviceDesc`] gained `optixDeviceHeaderRoot`.
//!   - [`AccelerationStructureBuildInputTriangles`] gained `next`.
//!   - The reports of an entry point and of a pipeline in a compilation
//!     report gained `cacheKey`.
//!
//!   End the expression with `..Default::default()` where the struct has a
//!   `Default`. [`TextureDesc`] has none, so set `heap` to a null pointer and
//!   `heapOffset` to 0 there, which are the defaults of the header.
//! - `BufferUsage::ShaderTable` moved from `1 << 10` to `1 << 12`, and
//!   `BufferUsage::Shared` from `1 << 11` to `1 << 13`. The old bits mean
//!   `MicromapBuildInput` and `MicromapStorage`, so code that holds one of
//!   the old numbers asks for another usage and gets no error.
//! - [`StructType`], [`Feature`], and [`WindowHandleType`] gained values
//!   inside their lists, which moved the values after them. Use the constants
//!   instead of numbers.
//! - [`IDevice`] and [`ICommandEncoder`] gained methods inside their vtables.
//!   A program that implements one of them, or that calls a slot by its
//!   position, has to follow the new order.
//!
//! The crate re-exports [`slang_compiler_sys`], so a program that depended on
//! `slang-compiler-sys` only for the items of the bindings can drop that
//! dependency.
//!
//! On Linux, the build no longer needs the development headers of Xlib, the C
//! library of the X Window System.

#![expect(
    unsafe_code,
    reason = "the generated bindings declare foreign functions and call through vtables, which only unsafe code can do"
)]

#[cfg(any(
    all(target_os = "linux", target_env = "gnu"),
    all(target_os = "windows", target_env = "msvc", target_arch = "x86_64")
))]
pub use slang_compiler_sys;
#[cfg(any(
    all(target_os = "linux", target_env = "gnu"),
    all(target_os = "windows", target_env = "msvc", target_arch = "x86_64")
))]
use slang_src as _;

#[expect(
    missing_docs,
    non_snake_case,
    non_upper_case_globals,
    non_camel_case_types,
    clippy::exhaustive_structs,
    clippy::missing_safety_doc,
    clippy::undocumented_unsafe_blocks,
    clippy::multiple_unsafe_ops_per_block,
    clippy::upper_case_acronyms,
    clippy::too_many_arguments,
    clippy::derivable_impls,
    clippy::pub_underscore_fields,
    reason = "the generated bindings keep the names and signatures of the slang-rhi headers and leave each item's meaning to the documentation of slang-rhi, their structs mirror C++ structs that slang-rhi reads and fills in, each of their Default implementations states the default member initializers of the header, and the crate documentation states the safety contract that every generated function shares"
)]
#[expect(
    ffi_unwind_calls,
    reason = "the thunks call vtable entries declared with the unwinding ABI, because slang-rhi is C++ that calls Slang and the C++ standard library, through which an exception can escape, which is undefined behaviour through a non-unwinding ABI"
)]
mod bindings {
    include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
}

pub use bindings::*;
