//! Generates typed Rust bindings to the compute kernels and ray tracing
//! pipelines of a Slang file, for `slango`.
//!
//! [Slang](https://shader-slang.org) is a language for shaders, the programs
//! that run on a graphics processing unit (GPU). This crate is the generator
//! behind the macro `shader!` of the crate `slango-macros`, which is the
//! crate that a program uses. Call this crate directly only to work with the
//! generated code outside a macro call, such as to print it.
//!
//! [`generate`] compiles a Slang file with [`slango`], as
//! [`slango::Device::load_module`] does, and returns the Rust code of its
//! bindings. The documentation of `shader!` describes the generated items.
//!
//! The generated code embeds the compiled module, or with the feature `rhi`
//! of `slango` the Slang source of the module, and calls hidden items of
//! `slango` that keep no stability between versions. This crate therefore
//! requires `slango` of exactly its own version, and a crate that contains
//! the generated code depends on the `slango` of that version.
//!
//! For a file with a ray generation entry point, a function marked
//! `[shader("raygeneration")]` that starts the tracing of rays, the generated
//! code also holds the items for ray tracing pipelines: an enumeration for
//! each ray tracing stage, the structs that describe a pipeline and the
//! arguments of a trace, and the pipeline itself.
//!
//! `Shader` creates a pipeline with its methods `ray_tracing_pipeline` and
//! `ray_tracing_pipeline_with`. A file with a kernel whose method is
//! `ray_tracing_pipeline_with` gets the method of the kernel and only
//! `ray_tracing_pipeline` for its pipelines.
//!
//! These items, those of a kernel that uses an acceleration structure, the
//! geometry that rays are traced through, and those that take a descriptor
//! handle, a value through which a shader reaches a buffer, a texture, a
//! sampler, or an acceleration structure, exist only in a program whose
//! `slango` has the feature `rhi`. Hidden macros of `slango` leave them out of
//! a program with the feature `wgpu`, so the generator returns the same code
//! for both.
//!
//! This crate always enables the feature `wgpu` of its `slango`, because
//! `slango` builds only with one backend, and the generator needs one
//! whatever backend the generated code runs on.
//!
//! A program whose `slango` has the feature `rhi` can therefore use this
//! crate only as a build dependency, or through `slango-macros`, whose
//! `slango` belongs to the build of the macro. As a normal dependency of such
//! a program, it shares the program's `slango`, Cargo enables both backend
//! features on it, and the build of `slango` stops with an error.
//!
//! Every failure is an [`Error`]. Its [`Error::kind`] is [`ErrorKind::Io`]
//! when the file cannot be read, [`ErrorKind::Compile`] when Slang cannot
//! compile it, [`ErrorKind::Unsupported`] when the generator has no Rust type
//! for a parameter or a field, a kernel uses a pointer or cooperative vectors,
//! or `slango` does not support a ray tracing entry point, and
//! [`ErrorKind::NameConflict`] when the names of the module give no distinct
//! Rust names. [`Error::report`] gives the text of an error with each of its
//! causes.
//!
//! A file that the module, or a module that it imports, includes with
//! `#include` or `__include` is no failure of the generator. The generated
//! code then holds a `compile_error!` that names the file, and only a program
//! whose `slango` has the feature `rhi` gets that error.
//!
//! The same holds for a parameter or a field without a Rust type that belongs
//! to a kernel that uses an acceleration structure or takes a descriptor
//! handle, or to the items for ray tracing pipelines, because these exist only
//! with the feature `rhi`. The generator leaves out only that kernel or those
//! items, and the `compile_error!` holds the text of the error. The
//! documentation of `shader!` says which structures still get a struct. Every
//! kernel takes each global parameter, so such a global parameter is still an
//! [`Error`] when the file also has a kernel that does neither. What `slango`
//! itself refuses, such as a 64-bit scalar or a pointer, is always an
//! [`Error`].
//!
//! # Examples
//!
//! This example generates the bindings of a Slang file and prints them. It
//! needs the Slang library at run time, so it is compiled but not run:
//!
//! ```no_run
//! let tokens = slango_codegen::generate("/tmp/shaders/saxpy.slang")?;
//! println!("{tokens}");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Features
//!
//! - `vendored`, off by default: enables the feature `vendored` of
//!   slango, which links a Slang built from source statically into the
//!   program that runs the generator, in place of the Slang shared library of
//!   a Vulkan SDK. It adds and removes no item of the API.
//!
//! # Platform support
//!
//! The crate supports the platforms of [`slango`], which are Linux on x86-64,
//! Windows on x86-64, and macOS on Apple silicon and on x86-64.
//!
//! # Finding the Slang library
//!
//! `slango` links the Slang library through `slang-compiler-sys`, as the
//! [crate documentation of `slango`](slango) describes. With the Slang
//! shared library of the Vulkan SDK, a program that uses this crate needs
//! that library when it starts.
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
//! The promise of Semantic Versioning covers the functions and types of this
//! crate. Of the text that they generate, it covers only the items that the
//! documentation of
//! [`slango_macros::shader!`](../slango_macros/macro.shader.html) describes.
//! The rest of the generated code calls hidden items of [`slango`] and can
//! change in a minor release, so generate it again after every update instead
//! of keeping a copy.
//!
//! A minor or patch release may refuse input that an earlier release accepted
//! when that input let a program reach memory it must not reach, or gave wrong
//! results without an error.
//!
//! The release `1.1.0` makes an exception to the promise for a Slang file with
//! descriptor handles, as [Changes from 1.0.0](#changes-from-100) describes.
//!
//! The promise does not cover items that the documentation hides.
//!
//! # Changes from 0.2.0-alpha.1
//!
//! [`generate`] refuses some Slang files that the published release
//! `0.2.0-alpha.1` of this crate accepted. The section of the same name in the
//! crate documentation of `slango-macros` lists them, because the macro
//! refuses the same files, and the changes of the generated items.
//!
//! A file that cannot be read now fails with the kind [`ErrorKind::Io`], where
//! it failed with [`ErrorKind::Compile`].
//!
//! # Changes from 1.0.0
//!
//! [`generate`] took a descriptor handle, the `DescriptorHandle` of Slang, for a
//! `uint2`, and now gives it a handle type of [`slango`], such as
//! [`slango::TextureHandle`]. The code that it returns therefore differs for a
//! Slang file with a descriptor handle, and the build with the feature `rhi` of
//! [`slango`] refuses some of these files. The section of the same name in the
//! crate documentation of `slango-macros` lists both, with what a program has to
//! do, and the other changes of the generated items. Generate the code again,
//! because its hidden calls into [`slango`] changed.
//!
//! The generated structs of every file with a kernel or a ray generation entry
//! point gained methods, which the same section lists. A program that defines
//! an inherent method of the same name on one of these structs no longer
//! compiles.
//!
//! [`generate`] still refuses these files, now with another kind:
//!
//! - A file with a kernel that uses two parameters with one path fails with
//!   [`ErrorKind::Compile`], where it failed with [`ErrorKind::NameConflict`]
//!   in most cases.
//! - A file whose parameters hold a structure that inherits from another one
//!   fails with [`ErrorKind::Unsupported`], where it failed with
//!   [`ErrorKind::NameConflict`].
//!
//! [`generate`] now fails with the kind [`ErrorKind::Unsupported`] for a buffer
//! that a generated struct cannot hold, where it returned code that named a
//! missing field.
//!
//! For some parameters without a Rust type, [`generate`] now returns code with
//! a `compile_error!` instead of an error, as the start of this page describes.
//! A caller that matches on [`ErrorKind::Unsupported`] therefore gets [`Ok`]
//! for such a file. Only the build of the generated code with the feature
//! `rhi` of `slango` reports the parameter.

mod emit;
mod error;
mod names;

use std::path::Path;

use proc_macro2::TokenStream;
use slango::__private::Precompiled;

pub use error::{Error, ErrorKind, Result};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
pub struct ReadmeDoctests;

const COMPILE: &str = "generate the bindings of the Slang file";

/// Compiles the Slang file at `path` and returns the Rust code of its
/// bindings.
///
/// Use this to generate the bindings of a file, as the macro `shader!` of
/// `slango-macros` does. The code holds an item for each file that Slang
/// read, which makes Cargo build the crate that contains the code again when
/// one of them changes, and it names each such file by an absolute path, so
/// the code compiles in any Rust file. A relative `path` is resolved against
/// the working directory of the process.
///
/// # Examples
///
/// See the example of the [crate].
///
/// # Errors
///
/// Returns an [`Error`] of these kinds:
///
/// - [`ErrorKind::Io`] when a relative `path` cannot be resolved against the
///   working directory, or the file at `path` cannot be read as text, such as
///   when it does not exist.
/// - [`ErrorKind::Compile`] when Slang cannot compile the file, such as when it
///   imports a module that Slang does not find, when `path` is not valid
///   UTF-8, or when a kernel uses two parameters with one path, such as a
///   global `uniform float x` and a `uniform float x` of its own.
/// - [`ErrorKind::Unsupported`] when a kernel that uses no acceleration
///   structure, the geometry that rays are traced through, and takes no
///   descriptor handle has a parameter for which the generator has no Rust
///   type, or takes a structure with a resource
///   or a buffer that its generated struct cannot hold, as the section Limits
///   in the crate documentation of `slango-macros` describes. For any other
///   kernel and for the items for ray tracing pipelines, the returned code
///   holds a `compile_error!` instead, as the [crate] documentation describes.
///   It is also the kind when a kernel uses a pointer, a `ByteAddressBuffer`,
///   an `RWByteAddressBuffer`, or cooperative vectors, or when the path of a
///   file that Slang read is not valid UTF-8. In a file with a ray generation
///   entry point, a function marked `[shader("raygeneration")]`, it is also the
///   kind when `slango` does not support a ray tracing entry point or a global
///   parameter of the file.
/// - [`ErrorKind::NameConflict`] when two names of the module give the same
///   Rust name, or a name gives a Rust name that cannot be used.
pub fn generate(path: impl AsRef<Path>) -> Result<TokenStream> {
    generate_file(path.as_ref())
}

fn generate_file(path: &Path) -> Result<TokenStream> {
    let path = std::path::absolute(path).map_err(|error| {
        Error::new(ErrorKind::Io, COMPILE).with_detail(format!(
            "cannot resolve `{}` against the working directory: {error}",
            path.display()
        ))
    })?;
    let precompiled = slango::__private::precompile_file(&path)
        .map_err(|error| Error::new(kind_of(&error), COMPILE).with_source(error))?;
    generate_precompiled(&precompiled)
}

/// Returns the kind of a failure of `slango` to compile a file.
fn kind_of(error: &slango::Error) -> ErrorKind {
    match error.kind() {
        slango::ErrorKind::Io => ErrorKind::Io,
        slango::ErrorKind::UnsupportedParameter | slango::ErrorKind::Unsupported => {
            ErrorKind::Unsupported
        }
        _ => ErrorKind::Compile,
    }
}

/// Returns the Rust code of the bindings of a module that
/// `slango::__private::precompile_file` compiled.
///
/// Use this when the module is already compiled. The function calls no
/// Slang. It is hidden from the documentation and exempt from semantic
/// versioning, like the type that it takes, which `slango` keeps in a module
/// that is not part of its API, so it can change or go away in any version.
///
/// # Examples
///
/// This example generates the bindings of a module without kernels and
/// without imports, which hold only the struct `Shader`:
///
/// ```
/// use std::path::PathBuf;
///
/// use slango::__private::{Interface, LoadedModule, Precompiled, RayTracingInterface};
///
/// let path = PathBuf::from("/tmp/shaders/empty.slang");
/// let module = LoadedModule {
///     name: "empty".to_owned(),
///     path: path.clone(),
///     files: vec![path],
/// };
/// let precompiled = Precompiled {
///     interface: Interface {
///         kernels: Vec::new(),
///         dependencies: Vec::new(),
///         modules: vec![module],
///         ray_tracing: RayTracingInterface {
///             entry_points: Vec::new(),
///             parameters: Vec::new(),
///             structures: Vec::new(),
///         },
///         pointees: Vec::new(),
///     },
///     encoded: Vec::new(),
/// };
/// let tokens = slango_codegen::generate_precompiled(&precompiled)?;
/// assert!(tokens.to_string().contains("pub struct Shader"));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// Returns an [`Error`] of these kinds:
///
/// - [`ErrorKind::Unsupported`] when a kernel that uses no acceleration
///   structure, the geometry that rays are traced through, and takes no
///   descriptor handle has a parameter for which the generator has no Rust
///   type, or the path of a file that Slang
///   read is not valid UTF-8. For any other kernel and for the ray tracing
///   interface, the returned code holds a `compile_error!` instead, as the
///   [crate] documentation describes.
/// - [`ErrorKind::NameConflict`] when two names of the module give the same
///   Rust name, or a name gives a Rust name that cannot be used.
/// - [`ErrorKind::Compile`] when the description names no module, or
///   modules that import each other.
#[doc(hidden)]
pub fn generate_precompiled(precompiled: &Precompiled) -> Result<TokenStream> {
    emit::bindings(precompiled)
}
