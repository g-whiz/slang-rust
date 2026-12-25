//! The Slang source tree at a recorded commit, for the crates that build
//! Slang from source.
//!
//! [Slang](https://shader-slang.org) is a shader compiler. The crates
//! `slang-compiler-sys` and `slang-glslang-sys` can build Slang and parts of
//! its source tree from source and link them statically, which is the
//! vendored build that the Cargo feature `vendored` of `slang-compiler-sys`
//! selects and that `slang-glslang-sys` exists for. This crate is their
//! dependency in that build. Its build script obtains the source
//! tree that they build from, and the crate builds nothing itself and has no
//! API. A program does not depend on it directly. To build Slang from source,
//! a program enables the feature `vendored` of the crate of this project that
//! it uses, and the
//! [documentation of slang-compiler-sys](https://g-whiz.github.io/slang-rust/slang_compiler_sys/#linking-slang)
//! compares that build with the default build, which links the Slang of an
//! installed Vulkan SDK.
//!
//! The build script exports four values as `links` metadata, which Cargo
//! passes to the build script of each crate that depends on this crate
//! directly:
//!
//! - `DEP_SLANG_SRC_ROOT`: the absolute path of the top level of the source
//!   tree.
//! - `DEP_SLANG_SRC_COMMIT`: the full hash of its commit.
//! - `DEP_SLANG_SRC_BUILD_TAG`: its build tag, the version string of that
//!   Slang build, such as `2026.23.1`.
//! - `DEP_SLANG_SRC_SHARED_DIR`: the absolute path of the shared folder,
//!   which [The shared folder](#the-shared-folder) describes.
//!
//! # The recorded commit
//!
//! The source tree is always a shallow clone of one Slang commit, the
//! recorded commit `2cce5d213fa58ffe76336bd99a29a209e4ad1843`, whose build tag
//! is `2026.23.1`. It is the Slang that ships in the Vulkan software
//! development kit (SDK) that the crates are tested with.
//!
//! The version of a release of this crate names the release and the Slang
//! that it clones. It is the release, a hyphen, and `slang` with the numbers
//! of the build tag, with a missing patch number or commit count written as
//! `0`, followed by `g` and the first nine digits of the commit hash. The
//! version `1.0.0-slang.2026.23.1.0.g2cce5d213` therefore belongs to the
//! release `1.0.0` and names the build tag `2026.23.1`. Cargo treats that
//! version as a pre-release that sorts below `1.0.0`, so the requirement
//! `1.0.0` does not match it. The identifiers from `slang` on name the Slang
//! and do not change the release, and their numbers are numeric identifiers
//! so that versions order by the numbers of the build tag.
//!
//! Every crate that depends on this crate requires its exact version, with
//! `=`, which matches such a version too. A caret requirement on a
//! pre-release would let `cargo update` move a build to another Slang.
//!
//! # Another Slang commit
//!
//! The crates offer one way to build another Slang commit, which is Cargo's
//! `[patch]` table, and another commit is best effort. The crates are written
//! and tested against the recorded commit, and a commit whose required
//! submodules differ stops the build. To build another commit:
//!
//! 1. Fork this crate.
//! 2. Change `RECORDED_COMMIT` and `RECORDED_BUILD_TAG` in its file
//!    `recorded.rs` to the full commit hash and the build tag of that commit.
//! 3. Keep the version in its manifest, because every crate that depends on
//!    this crate requires that exact version, and Cargo uses a patch only when
//!    its version satisfies every requirement.
//! 4. Name the fork in the `[patch]` table of the root manifest of your
//!    project, such as with this table, in which the address and the branch
//!    are placeholders:
//!
//! ```toml
//! [patch.crates-io]
//! slang-src = { git = "https://example.com/user/slang-src.git", branch = "other-slang" }
//! ```
//!
//! The version of the fork then no longer names the Slang that it clones,
//! while the commit and the build tag that it exports do.
//!
//! # What a vendored build needs
//!
//! A vendored build needs these on the build machine:
//!
//! - The program `git`, on `PATH`.
//! - The program `cmake`, version 3.22 or later.
//! - The program `ninja`.
//! - A C++20 compiler. With the Microsoft toolchain, that is an installation
//!   of Visual Studio or its Build Tools with the C++ tools, which the build
//!   finds by itself, so it needs no developer command prompt.
//! - Python 3 on `PATH`, as `python3` or `python`, which the build of
//!   slang-glslang needs.
//! - libclang, which every build of `slang-compiler-sys` needs, with or
//!   without the feature `vendored`, as the
//!   [documentation of slang-compiler-sys](https://g-whiz.github.io/slang-rust/slang_compiler_sys/#libclang)
//!   describes.
//! - Network access for its first build in a Cargo target directory.
//!
//! It needs no Vulkan SDK and no `VULKAN_SDK`, and the program that it
//! builds needs no Slang library at run time.
//!
//! # What a vendored build costs
//!
//! - The first vendored build in a Cargo target directory clones Slang and
//!   builds Slang and slang-glslang from source, which takes minutes. Later
//!   builds in that target directory use the clone and the built libraries
//!   and need no network access, as [The shared folder](#the-shared-folder)
//!   describes.
//! - The shared folder takes several hundred megabytes for one Slang commit
//!   and target, and more on Windows than on Linux and macOS.
//!
//! # The shared folder
//!
//! The clone, and the libraries that the crates build from it, are kept in
//! the shared folder, which is the directory `slang-src` in the Cargo target
//! directory, or in the build directory when Cargo uses a separate one:
//!
//! - Every profile of a project, and both its host and its target units, use
//!   the one shared folder, so a procedural macro that links Slang and the
//!   program clone Slang once and build it once.
//! - `cargo clean` removes the folder with the rest of the target directory,
//!   and the next vendored build clones and builds again. Removing the folder,
//!   or any directory in it, is safe whenever no build runs.
//! - Two projects share the folder only when they share a Cargo target
//!   directory, such as through `CARGO_TARGET_DIR`.
//! - Nothing removes old entries of the folder, so it grows with each recorded
//!   commit and target that a project builds with.
//!
//! The build script finds the folder through the file `CACHEDIR.TAG` that
//! Cargo writes into a target directory or build directory that it creates.
//! It takes the nearest directory above its output directory `OUT_DIR` that
//! holds that file. When that directory is named after the target triple,
//! such as for a build with `--target`, and its parent directory holds the
//! file too, it takes the parent directory instead. It uses `OUT_DIR` itself
//! when it finds no such directory. In these
//! cases Cargo wrote no such file, so each unit clones and builds in its own
//! output directory instead, which is correct but takes the time and the disk
//! space once for each unit:
//!
//! - A target directory or build directory that existed before the first
//!   build, such as one created with `mkdir`, restored from a cache of a
//!   continuous integration service, or mounted as a volume.
//! - A target directory whose `CACHEDIR.TAG` someone deleted.
//! - The temporary target directory of `cargo install` from crates.io or from
//!   git.
//!
//! # For build scripts that depend on this crate
//!
//! This crate promises these to the build script of a crate that depends on
//! it:
//!
//! - The four values `DEP_SLANG_SRC_ROOT`, `DEP_SLANG_SRC_COMMIT`,
//!   `DEP_SLANG_SRC_BUILD_TAG`, and `DEP_SLANG_SRC_SHARED_DIR`, with the
//!   meanings that the start of this page gives.
//! - `DEP_SLANG_SRC_ROOT` is a work tree of the recorded commit, which every
//!   build in the target directory reads, so a dependent treats it as
//!   read-only. A build that writes into its source tree, as the build of
//!   Slang does, runs on a copy of the tree, and any other build runs outside
//!   the tree.
//! - The tree holds the recorded commit with exactly these submodules checked
//!   out: `external/cmark`, `external/fast_float`, `external/lua`,
//!   `external/lz4`, `external/miniz`, `external/spirv-headers`,
//!   `external/unordered_dense`, `external/vulkan`, `external/glslang`,
//!   `external/spirv-tools`, `external/slang-rhi`, and `external/optix-dev`.
//!   A build that needs another submodule fails. Each submodule is at the
//!   commit that the recorded commit names, except `external/optix-dev`,
//!   which is at `a1280c1863ff19d87f8e827468a4cc906ba9032a`, the headers of
//!   OptiX 9.0, because the slang-rhi of the recorded commit does not compile
//!   with the OptiX 9.1 headers that the recorded commit names.
//!
//! # The layout of the shared folder
//!
//! The rules of this section are internal to the crates of this project,
//! which all require the exact version of this crate. They can change in any
//! release, so a build script outside this project does not rely on them:
//!
//! - The work tree of the clone is the directory
//!   `src/<commit>-<submodules>/tree` of the shared folder, in which
//!   `<commit>` is the first 23 digits of the commit hash and `<submodules>`
//!   is the 16 lowercase hexadecimal digits of the 64-bit FNV-1a hash of the
//!   paths of the required submodules above, in the order of the list, and
//!   then the commit of `external/optix-dev` above, each followed by a NUL
//!   byte. The name has 40 characters, as many as a full commit hash, because
//!   every path in the tree grows with it and Windows limits a path to 260
//!   characters. The build checks the full commit of the tree, not the name. A
//!   change of the list or of the commit of `external/optix-dev` makes a new
//!   clone next to the old one, and a clone entry of an earlier version of
//!   this crate, such as `src/<full commit hash>`, stays unused.
//! - In the shared folder, the directory `src` belongs to this crate. Each
//!   dependent owns the directory named after its crate, such as
//!   `slang-compiler-sys`, keeps its entries there, and writes nowhere else
//!   in the folder.
//! - A dependent creates each entry as this crate creates the clone. It
//!   takes an exclusive lock on the file `<entry>.lock` with
//!   [`std::fs::File::lock`] and keeps it until the build script exits. While
//!   it holds the lock, it uses the entry when it exists, and otherwise it
//!   removes every directory `<entry>.tmp-<number>`, builds into
//!   `<entry>.tmp-<process id>`, writes the file `stamp` last with an old
//!   modification time, and renames the temporary directory to the entry.
//!   Nothing changes an entry after the rename, and an entry that has to be
//!   built again is removed, never edited.
//! - A build script that uses an entry emits `cargo::rerun-if-changed` for
//!   its file `stamp`, which for the clone is
//!   `src/<commit>-<submodules>/stamp`, so that
//!   Cargo runs the build script again when someone removed the entry.
//!
//! # What the crate fetches
//!
//! The build script clones the recorded commit, by its full hash, from
//! `https://github.com/shader-slang/slang.git` with a depth of one, and then
//! the commits that the gitlinks of that commit record for the submodules that
//! the vendored builds need, from the addresses that its `.gitmodules` names.
//! For `external/optix-dev`, it fetches the commit of the OptiX 9.0 headers
//! instead, by its full hash.
//! It fetches no tags and no history. git verifies the object ID of every
//! object that it receives, so the recorded commit and the commit of
//! `external/optix-dev` together identify the content of the whole tree.
//!
//! Every git command that reaches the network runs with these git settings,
//! so that only HTTPS can carry the clone, git never asks for credentials, and
//! a transfer that stays below 1000 bytes per second for 60 seconds fails
//! instead of hanging:
//!
//! - `protocol.allow=never` and `protocol.https.allow=always`.
//! - `http.lowSpeedLimit=1000` and `http.lowSpeedTime=60`.
//! - `GIT_TERMINAL_PROMPT=0` in its environment.
//!
//! Your own git configuration still applies, such as a proxy or a rule that
//! rewrites addresses. The build script reaches the network only when the
//! shared folder holds no clone of the recorded commit, and never when the
//! environment variable `CARGO_NET_OFFLINE` is `true`, which Cargo's option
//! `--offline` does not set for a build script. It then stops the build with
//! an error, and it never falls back to an installed Slang. It runs git and
//! nothing else, and it runs no code of the tree.
//!
//! When git leaves a tracked file of the tree or of a required submodule out
//! of the work tree, the build stops with an error that starts with "the
//! clone of the Slang commit", names the longest missing path and its length
//! in the clone entry, and advises a Cargo target directory with a shorter
//! path, set through `CARGO_TARGET_DIR`. Git leaves out a file that it cannot
//! create, most often because its path is longer than Windows allows.
//!
//! When git cannot start, the build stops with an error that starts with
//! "cannot start" and says that a vendored build needs git on `PATH`. When a
//! git command that reaches the network fails, the error names the command,
//! says that it ended while cloning Slang at the recorded commit, and holds
//! what git wrote to its standard error. The next build with network access
//! clones the tree, and a build without the feature `vendored` needs no
//! network access.
//!
//! # Features
//!
//! This crate has no Cargo features.
//!
//! # Platform support
//!
//! The build needs git on `PATH` and network access for the first build in a
//! target directory. The vendored builds that use it are tested on `x86_64`
//! Linux, `x86_64` Windows, and aarch64 macOS.
//!
//! # Stability
//!
//! This crate has no Rust API. The names, layout, and content of the files
//! that it keeps in the shared folder are internal to the crates of the
//! slang-rust project and can change in any release. A minor release can raise
//! the minimum supported Rust version, and a patch release does not.
//!
//! The version of this crate ends with the version of the Slang that it
//! clones, as in `1.0.0-slang.2026.23.1.0.g2cce5d213`. Cargo reads that ending
//! as a pre-release, so a requirement such as `"1.0"` does not match it. The
//! crates that use this one require its exact version, so a program needs no
//! requirement of its own.
//!
//! All crates of the slang-rust project are released together, and each
//! requires the others at exactly the versions of its own release.
