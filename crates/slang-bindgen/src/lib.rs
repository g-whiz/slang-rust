//! Generates the raw Rust bindings of `slang-compiler-sys` from the Slang
//! headers, and those of `slang-rhi-sys` from the headers of slang-rhi.
//!
//! Slang is a shader compiler, a compiler for the programs that run on a
//! graphics processing unit (GPU), and its C++ header `slang.h` declares its
//! API. This crate parses that header with libclang, the C and C++ parser
//! library of the LLVM project, and returns the Rust declarations of that
//! API as text, so that no vtable, UUID, or thunk is written by hand. A
//! vtable is the table of function pointers through which C++ calls a
//! virtual method, a UUID is the 128-bit identifier of an interface, and a
//! thunk is the Rust function that calls one method through the vtable.
//!
//! The build script of `slang-compiler-sys` calls [`generate`] in every
//! build, on the headers of the Slang that the build links, and includes the
//! two texts from its output directory. The build script of `slang-rhi-sys`
//! calls [`generate_slang_rhi`] in the same way on the headers of slang-rhi,
//! the render hardware interface of the Slang source tree, whose bindings
//! refer to the Slang types of `slang-compiler-sys`. Use this crate directly
//! only to see the bindings that a build of either crate compiles, such as to
//! compare the bindings of two Slang versions. Programs that use Slang depend
//! on `slang-compiler-sys`, or on the safe crate `slang-compiler`, instead.
//!
//! The generator parses the headers once, for the target that its caller
//! names, and decides which declarations to include through a rule set that
//! is part of this crate. It fails on every declaration and macro that no
//! rule decides, on every rule that decides nothing, and on every construct
//! that the generated Rust cannot express, so the headers of a Slang other
//! than the one that the rule set was written for can make it fail. The
//! generated text holds no comment and no inner attribute, so that a crate
//! can include it with [`include!`], and it is not formatted.
//!
//! # Examples
//!
//! This example generates the bindings from an installed Vulkan SDK for
//! `x86_64` Linux. It needs libclang and the Slang headers at run time, so it
//! is compiled but not run:
//!
//! ```no_run
//! let generated =
//!     slang_bindgen::generate("/tmp/vulkan-sdk/include/slang", "x86_64-unknown-linux-gnu")?;
//! assert!(generated.bindings.contains("pub unsafe trait Interface"));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! The package also has a binary, `slang-bindgen`, which takes a header
//! directory, a target triple, and an output directory, and writes the two
//! texts there as `bindings.rs` and `symbols.rs`.
//!
//! # Features
//!
//! This crate has no Cargo features.
//!
//! # Platform support
//!
//! The generator runs on every platform that the crate `clang-sys`
//! supports. It loads libclang when it runs, not when it is compiled, so the
//! crate builds without libclang, and a missing libclang is an error of kind
//! [`ErrorKind::Libclang`]. It finds libclang in the directory that the
//! environment variable `LIBCLANG_PATH` names, or otherwise in the locations
//! that `clang-sys` searches on each platform. Only one libclang instance can
//! exist in a process, so a process calls the generator from one thread at a
//! time, and a call during another one is an error of kind
//! [`ErrorKind::LibclangInUse`]. A later call, from the same thread or from
//! another one, works once the earlier call has returned.
//!
//! The first call that loads libclang keeps it loaded until the process
//! exits. On Windows, a process that unloaded `libclang.dll` after using it
//! can crash when it exits, so the generator never unloads it.
//!
//! Every parse uses the shim headers of this crate in place of the system
//! headers, so the text depends only on the Slang headers and the target,
//! not on the machine that runs the generator. The generator keeps no list of
//! targets. It refuses what it cannot generate correctly for the target of
//! the parse, and the generated layout assertions compare every struct with
//! the layout that libclang reports for that target.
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
//! crate, but not the text that they generate. The generated bindings, the
//! list of C functions, the ABI probe, and the C++ wrapper functions depend on
//! the headers that the generator reads, and their form can change in a minor
//! release.
//!
//! A minor or patch release may refuse input that an earlier release accepted
//! when that input let a program reach memory it must not reach, or gave wrong
//! results without an error.
//!
//! # Changes from 0.2.0-alpha.1
//!
//! - [`generate_slang_rhi`] takes its three directories in the struct
//!   [`SlangRhiHeaders`], whose fields name them.
//! - [`generate_slang_rhi`] returns a [`GeneratedSlangRhi`], whose field
//!   `abi_probe` is a `String` and which also holds the C++ wrapper functions
//!   in the field `wrappers`. [`Generated`] no longer has the field
//!   `abi_probe`, which [`generate`] always left empty.
//! - A call while this process already holds a libclang instance fails with
//!   [`ErrorKind::LibclangInUse`], where it failed with
//!   [`ErrorKind::Libclang`].
//! - `ErrorKind::NameCollision` is [`ErrorKind::NameConflict`].
//! - `slang-bindgen --help` prints the usage on standard output and succeeds.

mod check;
mod emit;
mod error;
mod model;
mod parse;
mod probe;
mod rules;

use std::path::Path;
use std::sync::{Arc, OnceLock};

use clang::{Clang, Index};

pub use error::{Error, ErrorKind, Location, Result};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
pub struct ReadmeDoctests;

const CLANG_EXISTS: &str = "an instance of `Clang` already exists";

/// The texts that one call of [`generate`] returns.
///
/// The texts come from the same parse of the headers, so the list of C
/// functions always matches the bindings.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Generated {
    /// The raw bindings, which start with a `compile_error!` for every
    /// target whose pointers are not 64 bits wide.
    pub bindings: String,
    /// The constant `C_FUNCTIONS`, which pairs the name of every C function
    /// of the bindings with its address, in declaration order, for a module
    /// that includes it next to the crate `slang_compiler_sys`.
    pub symbols: String,
}

/// The texts that one call of [`generate_slang_rhi`] returns.
///
/// The texts come from the same parse of the headers, so the list of C
/// functions, the ABI probe, and the wrapper functions always match the
/// bindings.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct GeneratedSlangRhi {
    /// The raw bindings, which start with a `compile_error!` for every
    /// target whose pointers are not 64 bits wide.
    pub bindings: String,
    /// The constant `C_FUNCTIONS`, which pairs the name of every C function
    /// of the bindings with its address, in declaration order, the
    /// declaration of the C function `slang_rhi_sys_abi_probe_slots` of the
    /// ABI probe, and the constant `VTABLE_SLOTS`, for a module that includes
    /// them next to the crate `slang_rhi_sys`.
    pub symbols: String,
    /// The C++ translation unit that checks the layout of the bindings
    /// against the compiler that builds slang-rhi.
    pub abi_probe: String,
    /// The C++ translation unit of the wrapper functions.
    ///
    /// A wrapper function is an `extern "C"` function that calls one virtual
    /// method that takes or returns an aggregate by value, with each such
    /// aggregate passed by pointer and a returned aggregate written through a
    /// last pointer parameter `out`. The compiler that builds slang-rhi
    /// compiles the unit, so that it decides how the method receives the
    /// aggregate on its target. Each function is `noexcept`, so a C++
    /// exception inside it terminates the process. The bindings declare each
    /// wrapper and give the interface of its method a thunk of the same name
    /// as the method that calls it, while the vtable keeps the slot of the
    /// method as an untyped field.
    pub wrappers: String,
}

/// The three directories of the headers that [`generate_slang_rhi`] reads.
///
/// The names of the fields keep the directories apart, because a swap of two
/// of them gives an error that does not say so.
#[expect(
    clippy::exhaustive_structs,
    reason = "a caller builds the struct with a literal, whose field names keep the three directories apart"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SlangRhiHeaders<'a> {
    /// The `include` directory of slang-rhi, which holds `slang-rhi.h`.
    pub rhi: &'a Path,
    /// The directory that holds the `slang-rhi-config.h` that the configure
    /// step of slang-rhi wrote, so that the parse sees the configuration that
    /// the library was built with.
    pub config: &'a Path,
    /// The directory that holds the headers of the Slang that the same build
    /// links, which is the directory that [`generate`] takes.
    pub slang: &'a Path,
}

/// Generates the raw bindings and the list of their C functions from the
/// Slang headers in `header_dir` for the target `target`.
///
/// Use this in a build script to get the bindings of the Slang that the
/// build links. `header_dir` is the directory that holds `slang.h`, which is
/// `include/slang` in a Vulkan SDK, and `target` is a target triple that
/// libclang knows, such as `x86_64-pc-windows-msvc`. The function loads
/// libclang, which stays loaded until the process exits, parses the headers
/// once for the target, and returns both texts without formatting them. It
/// writes no file and starts no process.
///
/// # Examples
///
/// This example writes the bindings into a file. It needs libclang and the
/// Slang headers at run time, so it is compiled but not run:
///
/// ```no_run
/// let generated =
///     slang_bindgen::generate("/tmp/vulkan-sdk/include/slang", "aarch64-apple-darwin")?;
/// std::fs::write("/tmp/bindings.rs", generated.bindings)?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// Returns an [`Error`] whose [`ErrorKind`] says what failed:
///
/// - [`ErrorKind::Io`] when the header directory, `slang.h` in it, or the
///   directory of the shim headers cannot be read.
/// - [`ErrorKind::Libclang`] when libclang cannot be loaded.
/// - [`ErrorKind::LibclangInUse`] when this process already holds a libclang
///   instance, such as during a call of the generator on another thread. Only
///   one instance may exist at a time, so call the generator from one thread
///   at a time: a later call works once the earlier one has returned.
/// - [`ErrorKind::Target`] when libclang refuses to parse for `target`,
///   which it does for a target triple that it does not know.
/// - [`ErrorKind::Diagnostic`] when the parse reports an error.
/// - [`ErrorKind::UnmatchedDeclaration`] when a declaration or a macro of the
///   headers matches no rule of the rule set.
/// - [`ErrorKind::StaleRule`] when a rule of the rule set decides no
///   declaration or macro of the headers.
/// - [`ErrorKind::Unsupported`] when an included declaration uses a construct
///   that the bindings cannot express, such as an aggregate passed by value,
///   a variadic function, an interface with several bases, or a method that
///   is overloaded, not pure virtual, or uses another calling convention.
/// - [`ErrorKind::Evaluation`] when a macro or a default member initializer
///   cannot be evaluated or does not fit its type.
/// - [`ErrorKind::NameConflict`] when two generated items would have the
///   same Rust name.
pub fn generate(header_dir: impl AsRef<Path>, target: &str) -> Result<Generated> {
    generate_with(&rules::SLANG, header_dir.as_ref(), target)
}

/// Generates the raw bindings of slang-rhi, the list of their C functions,
/// the ABI probe, and the wrapper functions from the slang-rhi headers for
/// the target `target`.
///
/// Use this in a build script that builds slang-rhi, to get the bindings of
/// the slang-rhi that the build links. `headers` names the three directories
/// that the generator reads, and `target` is a target triple that libclang
/// knows.
///
/// The bindings refer to every declaration of the Slang headers by its path
/// in the crate `slang_compiler_sys`, whose bindings [`generate`] writes for
/// the same headers and target, so that one native type has one Rust type.
/// The interfaces of slang-rhi implement the trait `Interface` of that crate.
/// The C functions are listed for a module that includes the list next to
/// the crate `slang_rhi_sys`.
///
/// [`GeneratedSlangRhi::abi_probe`] holds a C++ translation unit for the compiler
/// that builds slang-rhi. It asserts the size, the alignment, and the offset
/// of each field of every generated struct. It also defines the C function
/// `slang_rhi_sys_abi_probe_slots`, which writes the byte offset of the vtable
/// slot of every generated method into an array of `size_t` of the given
/// capacity and returns their number. With the Microsoft compiler on `x86_64`
/// Windows, it reads each offset from the code of the thunk that the compiler
/// generates for a pointer to the virtual method, and it writes `SIZE_MAX`
/// for a thunk whose code it does not recognize, as it does on every other
/// architecture of that compiler.
/// [`GeneratedSlangRhi::symbols`] also holds the declaration of that function and
/// the constant `VTABLE_SLOTS`, which pairs each method with the offset of
/// its field in the generated vtable struct, in the same order.
///
/// [`GeneratedSlangRhi::wrappers`] holds a second C++ translation unit for the same
/// compiler, with one wrapper function for each method that the rule set
/// wraps among those that take or return an aggregate by value. The bindings
/// declare each wrapper, give the method a thunk that calls it, and keep the
/// vtable slot of the method as an untyped field, so the ABI probe is the same
/// with and without the wrappers. [`GeneratedSlangRhi::symbols`] lists the
/// wrappers among the C functions.
///
/// # Examples
///
/// This example generates the bindings of slang-rhi for `x86_64` Linux. It
/// needs libclang and the headers at run time, so it is compiled but not run:
///
/// ```no_run
/// use std::path::Path;
///
/// use slang_bindgen::SlangRhiHeaders;
///
/// let headers = SlangRhiHeaders {
///     rhi: Path::new("/tmp/slang/external/slang-rhi/include"),
///     config: Path::new("/tmp/slang-rhi-build/include"),
///     slang: Path::new("/tmp/slang/include"),
/// };
/// let generated = slang_bindgen::generate_slang_rhi(&headers, "x86_64-unknown-linux-gnu")?;
/// std::fs::write("/tmp/bindings.rs", generated.bindings)?;
/// std::fs::write("/tmp/abi-probe.cpp", generated.abi_probe)?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// Returns an [`Error`] with the kinds that [`generate`] returns, for the
/// slang-rhi headers and for the Slang headers, which this function also
/// parses as [`generate`] does. These are added:
///
/// - [`ErrorKind::Io`] when one of the three directories, or `slang-rhi.h`
///   in [`SlangRhiHeaders::rhi`], cannot be read.
/// - [`ErrorKind::Unsupported`] when a declaration of slang-rhi refers to a
///   Slang type that the bindings of [`generate`] do not declare in the form
///   that the reference needs, and when the bindings cannot follow the
///   vtable order of the Microsoft C++ ABI on a target that libclang resolves
///   to Windows with the `msvc` environment, such as `x86_64-pc-windows-msvc`
///   or `x86_64-pc-win32`. That ABI gives the virtual methods of one name
///   adjacent slots in reverse declaration order, at the place where the
///   class first declares any member of that name, such as a method that is
///   not virtual or a nested type. The bindings follow that order only when
///   the virtual methods of one name are declared next to each other and no
///   other member of that name declared before them changes their place.
/// - [`ErrorKind::Unsupported`] when a wrapped method takes an array, which a
///   wrapper function cannot pass.
/// - [`ErrorKind::StaleRule`] when the rule set wraps a method that it does
///   not keep as an untyped vtable slot.
pub fn generate_slang_rhi(
    headers: &SlangRhiHeaders<'_>,
    target: &str,
) -> Result<GeneratedSlangRhi> {
    generate_with_external(&rules::SLANG, &rules::SLANG_RHI, headers, target)
}

fn generate_with_external(
    external_rules: &rules::RuleSet,
    rules: &rules::RuleSet,
    headers: &SlangRhiHeaders<'_>,
    target: &str,
) -> Result<GeneratedSlangRhi> {
    let SlangRhiHeaders { rhi, config, slang } = *headers;
    readable_dir(config, "the directory of the configured header")?;
    main_header(slang, external_rules)?;
    let clang = start(rhi, rules)?;
    let index = Index::new(&clang, false, false);
    let (_, external) = run(&index, external_rules, &[slang], target, None)?;
    let (selection, emitted) = run(
        &index,
        rules,
        &[rhi, config, slang],
        target,
        Some(&external.types),
    )?;
    emit::with_native_units(emitted, &selection, rules)
}

fn generate_with(rules: &rules::RuleSet, header_dir: &Path, target: &str) -> Result<Generated> {
    let clang = start(header_dir, rules)?;
    let index = Index::new(&clang, false, false);
    let (_, emitted) = run(&index, rules, &[header_dir], target, None)?;
    Ok(Generated {
        bindings: emitted.bindings,
        symbols: emitted.symbols,
    })
}

fn main_header(header_dir: &Path, rules: &rules::RuleSet) -> Result<()> {
    readable_dir(header_dir, "the header directory")?;
    let main_header = header_dir.join(rules.main_header);
    std::fs::File::open(&main_header)
        .map(drop)
        .map_err(|error| {
            Error::new(
                ErrorKind::Io,
                format!("cannot read the main header {}", main_header.display()),
            )
            .with_source(error)
        })
}

fn start(header_dir: &Path, rules: &rules::RuleSet) -> Result<Clang> {
    main_header(header_dir, rules)?;
    readable_dir(&parse::shim_dir(), "the directory of the shim headers")?;
    keep_libclang_loaded()?;
    Clang::new().map_err(|reason| libclang_error(&reason))
}

fn run(
    index: &Index<'_>,
    rules: &rules::RuleSet,
    dirs: &[&Path],
    target: &str,
    external: Option<&emit::TypeNames>,
) -> Result<(check::Selection, emit::Emitted)> {
    let source = parse::Source {
        dirs,
        initializers_in_place: rules.initializers_in_place,
        main_header: rules.main_header,
        language: rules.language,
        defines: rules.defines,
    };
    let model = parse::parse(index, target, &source)?;
    let mut selection = check::select(model, rules, target)?;
    check::evaluate(&mut selection, rules, |evaluations| {
        parse::evaluate(index, target, &source, evaluations)
    })?;
    check::validate(&selection, rules, target, external)?;
    let emitted = emit::emit(&selection, rules, target)?;
    Ok((selection, emitted))
}

fn readable_dir(dir: &Path, what: &str) -> Result<()> {
    std::fs::read_dir(dir).map(drop).map_err(|error| {
        Error::new(
            ErrorKind::Io,
            format!("cannot read {what} {}", dir.display()),
        )
        .with_source(error)
    })
}

fn keep_libclang_loaded() -> Result<()> {
    static LIBCLANG: OnceLock<Arc<clang_sys::SharedLibrary>> = OnceLock::new();
    if LIBCLANG.get().is_some() {
        return Ok(());
    }
    let previous = clang_sys::set_library(None);
    let loaded = clang_sys::load().map_err(|reason| libclang_error(&reason));
    let library = clang_sys::set_library(previous);
    loaded?;
    if let Some(library) = library {
        LIBCLANG.get_or_init(|| library);
    }
    Ok(())
}

fn libclang_error(reason: &str) -> Error {
    if reason == CLANG_EXISTS {
        return Error::new(
            ErrorKind::LibclangInUse,
            "cannot use libclang, because this process already holds a libclang instance",
        );
    }
    Error::new(
        ErrorKind::Libclang,
        format!("cannot load libclang: {reason}"),
    )
}

#[cfg(test)]
mod tests;
