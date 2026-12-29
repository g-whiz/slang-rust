//! Safe Rust wrappers over the Slang shader compiler.
//!
//! [Slang](https://shader-slang.org) is a compiler for shaders, the programs
//! that run on a graphics processing unit (GPU). It compiles the Slang
//! language to the formats that graphics APIs take, such as SPIR-V, the
//! binary shader format of Vulkan, and it reflects compiled code, which means
//! that it describes the parameters and types that the code uses. This crate
//! gives Rust programs a safe API for that, with no GPU dependency. It sits on
//! [`slang-compiler-sys`](slang_compiler_sys), the raw bindings of Slang's
//! native API, and the crate `slango` builds on it to run Slang code on a
//! GPU. Use this crate to compile and reflect shaders, and
//! `slang-compiler-sys` only to reach a part of Slang that this crate does not
//! wrap. This crate re-exports it as [`slang_compiler_sys`], the version whose
//! types appear in the signatures of this crate, so a program needs no
//! dependency of its own on it.
//!
//! The crate offers the [`GlobalSession`], the root object of Slang from
//! which every compilation starts, with its builder and the check of which
//! [`CompileTarget`] values Slang can produce. It offers the [`Session`], the
//! context of a compilation with its targets, search paths, macros, and
//! [`CompilerOptions`], which [`SessionBuilder`] checks and creates. A
//! session loads each [`Module`], a
//! unit of Slang source, from text, from a file on its search paths, or from
//! Slang's compiled form. A module yields each [`EntryPoint`], a function
//! that a graphics API calls. [`Session::compose`] combines them into a
//! [`ComponentType`], which [`ComponentType::specialize`] can specialize,
//! and linking returns a [`LinkedProgram`], which generates code as a
//! [`Blob`] and reports [`Metadata`] about it. The method `layout` of each of
//! them returns a [`reflection::ProgramLayout`], the start of reflection,
//! which describes each parameter of the code with its type and where it
//! sits in memory and in the bindings of a target, the numbered slots
//! through which a shader reaches its resources. The module [`reflection`]
//! holds every handle of reflection. Every failure is an [`Error`] with the
//! [`Diagnostics`] that Slang prints. A session cannot take a custom file
//! system.
//!
//! These rules hold for every object of the crate:
//!
//! - No object that holds a Slang object is [`Send`] or [`Sync`], because
//!   Slang documents its objects as not safe to use from several threads at
//!   once. Errors, diagnostics, the enumerations of settings, options,
//!   targets, and builders that hold only settings are both. [`Component`]
//!   and [`SpecializationArg`] borrow objects that hold Slang objects, so
//!   they are neither.
//! - Each object holds the object that Slang created it from, so a
//!   [`Session`] keeps its [`GlobalSession`] alive, and a [`Module`], an
//!   [`EntryPoint`], a [`ComponentType`], a [`LinkedProgram`], a [`Blob`],
//!   and [`Metadata`] keep their [`Session`] alive. Dropping a handle in any
//!   order is safe. A handle of [`reflection`] borrows the object that it
//!   came from, so the compiler rejects a use after that object is dropped.
//! - An object of one session is rejected by a method of another session
//!   with [`ErrorKind::InvalidArgument`], before any call into Slang.
//! - Slang is not reentrant. A method that would call Slang while another
//!   call of this crate into Slang is in progress on the same thread panics
//!   instead. Only code that Slang calls back during a call can do that.
//! - Every failure is an [`Error`], whose [`Error::kind`] says what went
//!   wrong. When Slang printed messages for the failed call, the error holds
//!   them, and a call that succeeds with messages returns them in a
//!   [`Compiled`] record together with its value.
//!
//! Aborts of the process, instead of errors, happen when a C++ exception
//! escapes a call of this crate into Slang. Slang is written in C++ and
//! catches its exceptions in most calls, but the recorded Slang lets one escape
//! some calls for some inputs. The crate then writes one line to standard
//! error that names the Slang call and aborts the process, before any
//! destructor of the crate or of the program runs. When the program is built
//! with `panic = "abort"`, the process aborts at the call without that line.
//! [`std::panic::catch_unwind`] cannot catch either. Any call into Slang can
//! abort this way, so a method states the abort in its own documentation
//! only when an exception has been observed to escape the call that it
//! makes. That is so for [`Module::entry_point_with_stage`] with a parameter
//! type nested more than 128 levels deep, for the method `layout` of each
//! component type with a parameter whose type nests 127 or more structures,
//! and for some methods of [`reflection`] on a type or a layout whose sizes
//! a generic value parameter gives.
//!
//! # Examples
//!
//! This example compiles a compute shader, a shader that runs as a general
//! computation on the GPU, to SPIR-V for version 1.5 of SPIR-V, and prints
//! the size of the code and any messages of Slang. It then lists the
//! parameters of the entry point with the kind of each parameter's type,
//! through the layout of the program, and unwraps the constant buffer, a
//! buffer of uniform data, that Slang can place around them. It needs the
//! Slang shared library at run time, which the dynamic loader must find, so
//! it is compiled but not run:
//!
//! ```no_run
//! use slang_compiler::reflection::TypeKind;
//! use slang_compiler::{CompileTarget, Component, GlobalSession, Session, Target};
//!
//! let source = r#"
//!     RWStructuredBuffer<float> data;
//!     [shader("compute")]
//!     [numthreads(64, 1, 1)]
//!     void scale(uint3 id : SV_DispatchThreadID, uniform float factor) { data[id.x] *= factor; }
//! "#;
//!
//! let global = GlobalSession::new()?;
//! let session = Session::builder(&global)
//!     .target(Target::new(CompileTarget::Spirv).profile("spirv_1_5"))
//!     .build()?;
//! let spirv = session.target_index(0)?;
//!
//! let module = session.load_module_from_source("kernels", "kernels.slang", source)?;
//! if !module.diagnostics.is_empty() {
//!     eprintln!("{}", module.diagnostics);
//! }
//! let module = module.into_value();
//! let entry_point = module.entry_point("scale")?;
//! let program = session
//!     .compose(&[Component::Module(&module), Component::EntryPoint(&entry_point)])?
//!     .into_value()
//!     .link()?
//!     .into_value();
//!
//! let code = program.entry_point_code(0, spirv)?;
//! if !code.diagnostics.is_empty() {
//!     eprintln!("{}", code.diagnostics);
//! }
//! println!("{} bytes of SPIR-V", code.value.as_bytes().len());
//!
//! let layout = program.layout(spirv)?.into_value();
//! for entry in layout.entry_point_layouts() {
//!     let Some(scope) = entry.var_layout().and_then(|v| v.type_layout()) else {
//!         continue;
//!     };
//!     let parameters = match scope.kind()? {
//!         TypeKind::ConstantBuffer | TypeKind::ParameterBlock => scope
//!             .element_var_layout()
//!             .and_then(|v| v.type_layout())
//!             .unwrap_or(scope),
//!         _ => scope,
//!     };
//!     for field in parameters.field_layouts() {
//!         let name = match field.variable() {
//!             Some(variable) => variable.name()?.unwrap_or("<unnamed>"),
//!             None => "<unnamed>",
//!         };
//!         let kind = field.type_layout().map(|t| t.kind()).transpose()?;
//!         println!("{name}: {kind:?}");
//!     }
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Features
//!
//! - `vendored`, off by default: links a Slang that slang-compiler-sys
//!   builds from source statically, in place of the Slang shared library of a
//!   Vulkan SDK, and installs the loader of the crate slang-glslang-sys on
//!   every global session that this crate creates, so that the static Slang
//!   optimizes SPIR-V. It adds and removes no item of the API, so code that
//!   compiles without it compiles with it. What such a build needs is in the
//!   crate documentation of slang-src, the crate that obtains the Slang
//!   source tree, and in [Finding the Slang library](#finding-the-slang-library).
//!
//! # Platform support
//!
//! The crate supports the platforms of `slang-compiler-sys`, which are 64-bit
//! only: Linux on x86-64, `x86_64-unknown-linux-gnu`, Windows on x86-64 with
//! the Microsoft toolchain, `x86_64-pc-windows-msvc`, and macOS on Apple
//! silicon, `aarch64-apple-darwin`, and on x86-64, `x86_64-apple-darwin`. It
//! behaves the same on each.
//!
//! # Finding the Slang library
//!
//! `slang-compiler-sys` finds the Slang library and links it, as its
//! [crate documentation](slang_compiler_sys) describes. By default, that is
//! the Slang shared library of the Vulkan SDK of the build, which the dynamic
//! loader has to find when the program starts, and the build needs the SDK
//! and libclang. With the feature `vendored`, the build clones the Slang
//! source tree, builds Slang from it, and links it statically, so the program
//! needs no Slang library at run time. That build needs no Vulkan SDK, and
//! the crate documentation of `slang-src` states what it needs instead and
//! where it keeps the clone and the built libraries. A program that also
//! calls the macro of `slango-macros` enables the feature there as well, as
//! the crate documentation of `slango-macros` explains. Creating a global
//! session checks that the loaded library is the build that this crate was
//! built for, and fails with [`ErrorKind::VersionMismatch`] when it is not.
//! [`slang_compiler_sys::BUILD_INFO`] records which Slang the build links
//! and whether it links it statically or dynamically.
//!
//! The crate is written and tested against the Slang that the version of
//! `slang-src` that `slang-compiler-sys` requires records, and another Slang
//! is best effort.
//!
//! A statically linked Slang has no slang-glslang of its own, the part of
//! Slang that optimizes SPIR-V. With the feature `vendored` of this crate,
//! every global session that this crate creates gets the loader of
//! `slang-glslang-sys`, which provides it from the program. A global session
//! that [`GlobalSession::from_raw`] adopts gets no loader, and neither does a
//! build that enables the feature `vendored` of `slang-compiler-sys` but not
//! that of this crate. Such a global session loads slang-glslang only when the
//! dynamic loader finds a shared library of it, and otherwise returns SPIR-V
//! that is not optimized. The only sign is in the [`Diagnostics`] of the
//! first successful generation of SPIR-V in each global session, which begin
//! with `error[E00100]: failed to load downstream compiler 'spirv-opt'`. What
//! [`GlobalSession::check_target_support`] returns for SPIR-V on a statically
//! linked Slang is not established.
//!
//! # Process-level inputs
//!
//! The crate reads no environment variable. Slang and the operating system
//! read these inputs of the process, which the crate does not control:
//!
//! - `SLANG_RECORD_LAYER`: Unset by default, which leaves Slang's record
//!   layer, a debugging mode, off. When the variable switches the layer on,
//!   creating a global session returns recording proxies of Slang's objects,
//!   and Slang writes files.
//! - `SLANG_RUN_SPIRV_VALIDATION`: Unset by default, so Slang does not
//!   validate the SPIR-V that it generates directly. When it is `1`, Slang
//!   validates that SPIR-V, unless
//!   [`CompilerOptions::skip_spirv_validation`] is on.
//! - `PATH`: Slang finds downstream compilers through it, the separate
//!   programs that it runs for some targets, such as a C++ compiler for
//!   host code. A target whose program is missing fails at code generation.
//! - The working directory: Slang resolves every relative path against it,
//!   such as the path of a module file, a search path, or an included file.
//! - The library path of the dynamic loader, which is `LD_LIBRARY_PATH` on
//!   Linux, `DYLD_LIBRARY_PATH` on macOS, and `PATH` on Windows: it decides
//!   which Slang shared library the program loads, as
//!   [Finding the Slang library](#finding-the-slang-library) describes. A
//!   statically linked Slang does not need it, and with the feature
//!   `vendored` of this crate, its SPIR-V does not depend on it.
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
//! The promise of Semantic Versioning does not cover these parts, which can
//! change incompatibly in a minor release:
//!
//! - Every `as_raw`, `from_raw`, and `into_raw`, and every other item that
//!   takes or returns a type of the raw bindings, such as [`OptionName::new`].
//! - The re-exported crate [`slang_compiler_sys`], apart from the items that
//!   its own documentation names as stable.
//! - Every item that the documentation hides. Only the other crates of the
//!   slang-rust project use them.
//!
//! The raw bindings follow the headers of the Slang that the build links, so
//! another Slang can change them without a new release of this crate.
//!
//! A minor or patch release may refuse input that an earlier release accepted
//! when that input let a program reach memory it must not reach, or gave wrong
//! results without an error.
//!
//! # Changes from 0.2.0-alpha.1
//!
//! This section describes the release `1.0.0`. The section
//! [Changes from 1.0.0](#changes-from-100) describes the later changes.
//!
//! The crate is tested with Slang 2026.23.1, which a build with the feature
//! `vendored` also links. In a build with that Slang, [`OptionName`] accepts
//! the compiler options that Slang gained after the version that the
//! published release `0.2.0-alpha.1` was tested with.
//!
//! Some names changed, most of them to the names of Slang:
//!
//! | In `0.2.0-alpha.1` | Now |
//! | --- | --- |
//! | `TargetFormat` | [`CompileTarget`] |
//! | `MatrixLayout` | [`MatrixLayoutMode`] |
//! | `SessionBuilder::matrix_layout` | [`SessionBuilder::matrix_layout_mode`] |
//! | `CooperativeTypes::cooperative_matrix_types` | [`CooperativeTypes::matrix_types`] |
//! | `CooperativeTypes::cooperative_matrix_combinations` | [`CooperativeTypes::matrix_combinations`] |
//! | `CooperativeTypes::cooperative_vector_types` | [`CooperativeTypes::vector_types`] |
//! | `CooperativeTypes::cooperative_vector_combinations` | [`CooperativeTypes::vector_combinations`] |
//!
//! These changes can break a program as well:
//!
//! - The setters of [`CompilerOptions`] take and return the value, as those
//!   of [`SessionBuilder`] and [`Target`] do, so a chain of them is an
//!   expression. Write `options = options.debug_info(level)` where you wrote
//!   `options.debug_info(level)` as a statement.
//!   [`CompilerOptions::set_int`] and [`CompilerOptions::set_string`] changed
//!   in the same way.
//! - `CompilerOptions::enable_warning` is
//!   [`CompilerOptions::enable_warnings`], because it takes a list of
//!   warnings.
//! - `OptionName::new` takes a
//!   [`CompilerOptionName`](slang_compiler_sys::CompilerOptionName) instead
//!   of a number. For a number, use `OptionName::try_from`.
//! - [`CompilerOptions::set_string`] takes both texts as `impl Into<String>`.
//!   Pass `"64"` where you passed `Some("64")`, and `""` where you passed
//!   `None`.
//! - `ProgramLayout::global_constant_buffer_binding` is gone, because the
//!   number that Slang reports there can be wrong.
//!
//! [`VariableLayout::binding_index`](reflection::VariableLayout::binding_index)
//! is new. It returns a binding number as a [`BindingIndex`], where
//! [`VariableLayout::offset`](reflection::VariableLayout::offset) returns it
//! as [`LayoutUnits`](reflection::LayoutUnits).
//!
//! These items are new as well:
//!
//! - The re-export [`slang_compiler_sys`].
//! - The constructors [`CompilerOptions::new`] and [`Diagnostics::new`].
//! - The methods [`EntryPoint::name`], [`TypeConformance::session`],
//!   [`TargetIndex::get`], [`OptionName::as_raw`], and
//!   [`LayoutSize::finite`](reflection::LayoutSize::finite).
//! - [`Clone`] for [`SessionBuilder`], `AsRef<[u8]>` for [`Blob`], and
//!   [`From`] for [`Component`] from a reference to each object that it can
//!   borrow.
//! - Equality and hashing of the handles [`Type`](reflection::Type),
//!   [`Function`](reflection::Function), [`Variable`](reflection::Variable),
//!   and [`Generic`](reflection::Generic), by identity within one session.
//!
//! # Changes from 1.0.0
//!
//! No program that was written for `1.0.0` needs a change.
//!
//! [`TypeLayout::find_field_index_by_name`](reflection::TypeLayout::find_field_index_by_name)
//! no longer ends the process for these layouts:
//!
//! - In a structure that inherits, it finds the fields that the structure declares
//!   itself, and fails with [`ErrorKind::InvalidArgument`] for an inherited field.
//! - In a `Tuple` or an `Optional`, whose parts have no names, it returns `None`.
//!
//! These items are new:
//!
//! - [`ComponentType::rename_entry_point`] gives an entry point another name in the
//!   generated code. Its errors report [`Operation::RenameEntryPoint`].
//! - [`Metadata::uses_bindless_resource_heap`] returns whether the generated code
//!   reaches resources through the bindless resource heap.
//! - These methods of [`Type`](reflection::Type) recognize types of the core module
//!   and return their parts:
//!   - [`Type::is_descriptor_handle`](reflection::Type::is_descriptor_handle) and
//!     [`Type::first_type_argument`](reflection::Type::first_type_argument)
//!   - [`Type::optional_value`](reflection::Type::optional_value)
//!   - [`Type::is_structured_buffer`](reflection::Type::is_structured_buffer) and
//!     [`Type::structured_buffer_element`](reflection::Type::structured_buffer_element)

#![expect(
    unsafe_code,
    reason = "the crate calls Slang through the raw bindings and counts the references of Slang objects, which only unsafe code can do"
)]

mod blob;
mod component;
mod cooperative;
mod enums;
mod error;
#[cfg(test)]
mod fake;
mod global_session;
mod guard;
mod mapping;
mod module;
mod options;
mod owned;
pub mod reflection;
mod session;
mod strings;

pub use blob::{BindingIndex, BindingSpace, Blob, Metadata};
pub use component::{Component, ComponentType, LinkedProgram, SpecializationArg, TypeConformance};
pub use cooperative::{
    CooperativeMatrixCombination, CooperativeMatrixType, CooperativeMatrixUse, CooperativeTypes,
    CooperativeVectorCombination, CooperativeVectorTypeUsageInfo, Scope,
};
pub use enums::{
    CompileTarget, DebugInfoLevel, FloatingPointMode, LanguageVersion, LineDirectiveMode,
    MatrixLayoutMode, OptimizationLevel, ParameterCategory, Stage, Toggle,
};
pub use error::{Compiled, Diagnostics, Error, ErrorKind, Operation, Result};
pub use global_session::{GlobalSession, GlobalSessionBuilder};
pub use guard::with_slang_call_guard;
pub use module::{DependencyFilePaths, EntryPoint, EntryPoints, LoadedModules, Module};
pub use options::{CompilerOptions, OptionName};
pub use session::{Session, SessionBuilder, Target, TargetIndex};
pub use slang_compiler_sys;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
pub struct ReadmeDoctests;
