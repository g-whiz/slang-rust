# Agent Instructions

Every coding agent reads this file before it works in this repository. `CLAUDE.md` imports it, so Claude Code loads the same instructions.

The repository holds an idiomatic Rust library for the Slang shader language and runtime: eleven crates, seven examples, the design documents, and the tooling. Technology Decisions describes each crate, and Project Status says what is released, what is not verified, and what does not exist yet.

Development happens inside the development container that the sibling repository slang-rs-env defines.

Best Current Practice (BCP) 14 defines the key words in the next paragraph.

The key words "MUST", "MUST NOT", "REQUIRED", "SHALL", "SHALL NOT", "SHOULD", "SHOULD NOT", "RECOMMENDED", "NOT RECOMMENDED", "MAY", and "OPTIONAL" in this document are to be interpreted as described in BCP 14 [RFC2119] [RFC8174] when, and only when, they appear in all capitals, as shown here.

## Hard Rules

1. **Documentation changes with the code, once.** In the same change as the code, the agent MUST update the design document of each crate or tool that the change alters, and every statement in another document that the change would otherwise make false. The next agent reads the documentation as true and builds on it, so a false statement misleads it.

   `AGENTS.md`, the architecture design, the tooling design, and `README.md` change only for such a statement, or when the change alters a rule, the repository layout, or what a user can do.

   The agent MUST NOT mirror a fact into several documents, because every copy can diverge. It states the fact once and cites that place. Documentation Maintenance lists what the agent re-reads.
2. **Documentation follows the writing guide.** The agent MUST write every document, and all application programming interface (API) documentation written with rustdoc, in accordance with `docs/writing-documentation.md`, because the agents and users that read a document depend on its conventions to interpret it. This includes the metadata rules for design documents and the API documentation rules of Section 7 of the writing guide. This file is an instruction file under Section 3.4 of that guide, so it has no metadata table or abstract, and its unnumbered headings are cited by name. Every document and all API documentation also follow `docs/avoiding-claudelish.md`, and every README also follows `docs/writing-readmes.md`.
3. **Rust code follows the coding standard.** The agent MUST write all Rust code in accordance with `docs/rust-coding-standards.md`, because a reviewer checks every change against it and rejects code that breaks it. The standard has two kinds of rules.

   An agent learns the rules that a lint or tool enforces from the failing check, by reading the lint's row in Section 4.5 and following Section 4.4. The judgement rules, listed in Appendix A, are what an agent reads before it writes Rust.

   A reviewer checks each change against them and cites the rule identifier in each finding. Section 1.2 of the standard says which sections to read for a change.
4. **Deterministic checks belong to tools.** The agent MUST leave every check that a deterministic tool can perform to that tool, and MUST NOT send anything that such a tool can find to an agent or a large language model (LLM) for review. A reviewer misses findings that a tool reports every time and spends effort that only judgement can use.

   An agent that checks by hand something a tool could check adds the tool check in the same change, or proposes it in its report when it cannot add it. A review agent does not report a finding that a configured tool already reports.

   A new rule that a tool can check goes into the tool configuration, not into a list of judgement rules, as Section 19 of the coding standard and Section 3.5 of the writing guide require. A rule that a tool could check but that no configured tool checks yet stays a judgement rule until a tool covers it.
5. **Comments follow the writing guide.** Rust source contains only the comments that Section 7.2 of the writing guide lists, which are API documentation on public items and `# Safety` sections and `// SAFETY:` comments on unsafe code, and never a `TODO` or a `FIXME`. In the `justfile` and the scripts, the only comments are text addressed to a human, such as the help comment of a recipe or the usage text of a script. No comment cites a project document, as Hard Rule 15 states.
6. **Lint exceptions use `#[expect]`.** The agent MUST record every lint exception as `#[expect(lint, reason = "...")]` on the narrowest scope that needs it and MUST NOT use `#[allow]`, because an `#[allow]` hides the lint silently for as long as it stays, while a stale `#[expect]` fails the check.

   No agent weakens the lint or tool configuration to make a check pass. Rules LINT-1 and LINT-2 in Section 4.4 of the coding standard define the form of an exception and when the configuration may change. The `reason` states the reason in plain words and names no rule identifier, as Hard Rule 15 requires.
7. **Soundness and security by default.** When two approaches are otherwise comparable, the agent MUST choose the sounder and more secure one and say so in its report, because unsound or insecure code that works is rarely revisited.

   Unsafe code appears only in `slang-compiler-sys`, `slang-compiler`, and `slang-glslang-sys`, which declares the one foreign function that returns its loader (SGL-13 of `docs/design/slang-glslang-sys.md`), and in the crates `slang-rhi-sys` and `slang-rhi` of M9, whose design documents record the reason (RSYS-2 of `docs/design/slang-rhi-sys.md`, RHI-2 of `docs/design/slang-rhi.md`). `slang-rhi-sys` holds only its generated bindings, and `slang-rhi` holds its unsafe code in the private modules that RHI-2 names and in the module of each wrapper. Any other crate that needs it records the reason in its design document first, as Section 4.4 of the coding standard states.

   Generated bindings, vtables, universally unique identifier (UUID) constants, thunks, and the generated list of C functions are never written by hand and never checked in. The build scripts of `slang-compiler-sys` and of `slang-rhi-sys` generate them into `OUT_DIR` in every build, for Slang and for slang-rhi, so the agent changes them only by changing the binding generator or its rule sets (FFI-1, COM-9, ARCH-33 of `docs/design/architecture.md`).

   No file in the repository contains a secret. A build script installs nothing, writes only inside `OUT_DIR` or the shared folder in the Cargo target directory of the build, and reaches no network, except the build script of `slang-src`, which clones the recorded commit of the Slang tree by its full hash (SYS-5). A continuous integration (CI) workflow verifies the SHA-256 checksum of every download whose upstream publishes one.
8. **Every action is a `just` recipe.** Every command, build step, and check is a recipe in the root `justfile`, which is one flat file with `[group]` attributes and no `just` modules, because modules hide their recipes from `just --list`. The agent invokes no script under `scripts/` directly when a recipe wraps it.

   Every recipe has a help comment, and every shell script starts with `#!/usr/bin/env bash` and `set -euo pipefail`. Every shell script and every recipe that contains shell is `shellcheck`-clean. Section 3.2 of `docs/design/tooling.md` lists every recipe, and Validating Changes names the recipes to run for each kind of change.
9. **No attribution.** No output contains a generated-by line, a `Co-Authored-By` trailer, or a link to an agent session, because such a line says nothing about the change and a session link can expose a private session. This covers commits, pull requests, issues, and files. The `commit-msg` hook rejects such lines, and `just merge` strips them.
10. **No extra documentation.** The agent writes no document beyond the root `README.md`, the `README.md` of each library crate, `AGENTS.md`, `CLAUDE.md`, and the `docs/` tree, with design documents in `docs/design/`, because every extra document is one more place that can diverge from the code.
11. **Work in a worktree.** Files change only in a git worktree under `.worktrees/`, never in the main checkout, because the main checkout is where `just merge` runs. Branches are named `feature/<short-description>`, lowercase and hyphenated, because the repository has no ticket keys.

   The agent commits without asking and pushes its branch to run CI, because the project opens no pull requests and a push to a branch that matches `feature/**` is what runs CI on a branch.

   The agent MUST run `just merge` only after the CI run for the last commit of the branch concluded `success` with every job succeeded, because a merge without that result can put a failing commit on `main`. A fresh branch that holds the tree of a verified branch counts as verified, as Development Workflow describes.

   The agent MAY push `main` after the merge. Agents open no pull requests and never force-push.
12. **Canadian English and ASCII punctuation.** All prose, including API documentation, commit messages, and recipe help text, uses Canadian English spelling and ASCII punctuation, as Section 8 of the writing guide defines. One spelling lets an agent find every occurrence of a word with one search.
13. **Consult the references before inventing a pattern.** When an agent is about to use a design pattern, or to make a design choice that the coding standard does not cover, it MUST look the topic up in `docs/rust-references.md` and read the sources starting at the highest tier. It MUST then extend the standard in the same change.

   A reviewer cannot check code against a rule that does not exist yet. Section 1.1 of the reference list gives the lookup steps, and Section 19 of the coding standard gives the steps to add a rule.
14. **Defects of Slang are not guarded against.** Where Slang has a genuine defect, the agent MUST NOT guard against it, screen input for it, or write a new test for it, and MUST implement the crates as if the defect did not exist. The owner can approve an exception, and the design document records it with its reason at the entry of the defect or question.

   The crates provide a safe interface on the explicit assumption that Slang behaves as documented. Shader source, type names, and other text passed to Slang are trusted input. The crates are sound for well-formed use, and a crash or an abort that a defect causes on pathological input is accepted and documented, not prevented.

   The checks that a safe interface needs stay whatever Slang's defects are: the bounds of indexes, null returns, the conversion of strings, objects of another session, and reentrant calls, which Slang documents as unsupported.

   The agent MUST record each defect once, in the list of known upstream bugs in Section 3.12 of `docs/design/slang-compiler.md`, or in Section 3.1 of `docs/design/slang-rhi.md` for a defect of slang-rhi, with the smallest known input, the call, the observed outcome, and the source location if already known, so that a later investigation can start from it. The agent MUST NOT investigate a defect further unless it blocks the work.

   The agent MUST add an entry for each defect that should be reported to the to-do list of upstream reports, `docs/upstream-reports.md`, in the same change that records the defect, because that list is the one place where the owner finds the reports to make. Section 2 of that list gives the rules for an entry.

   The agent MAY draft a bug report in that list as low-priority work and MUST NOT post it without the owner's explicit go-ahead in the current session, because a report speaks for the project in a public repository.
15. **Code cites no project document.** The agent MUST NOT cite, in a code file or a comment, a project document, which is a Markdown file under `docs/`, a section of one, or a rule identifier that a project document defines, such as `SLC-32` or `FFI-7`. A reader of the code or of a published crate sees it without the repository's documents, and a citation breaks when a document changes.

   The rule covers API documentation, ordinary comments, the `reason` strings of lint exceptions, error and panic messages, recipe help comments, script usage text, and comments in configuration files. Code also MUST NOT hold project history wording, such as "this version", a milestone, or a step.

   Where a citation would have carried a reason, the code MUST state the reason itself in plain words. The documents cite the code, never the reverse.

   The checker `check-doc-references` reports the path or file name of a project document, a section cited by number, and a rule identifier that a project document defines. `just check` and the `pre-commit` hook run it. No tool checks history wording, so that part stays a judgement rule.

## Project Status

This section is the one place for status, as of 2026-12-29. The agent updates it, and its date, in the same change that alters what exists, and it replaces what is no longer current instead of adding an account of the change. The git history holds that account.

### Releases

The published version is `1.0.0`, which crates.io holds for all eleven crates, with `slang-src` at `1.0.0-slang.2026.23.1.0.g2cce5d213`. Its tag `v1.0.0` is on the commit `d3b07a2`. The earlier releases are `0.1.0-alpha.1`, of eight crates, and `0.2.0-alpha.1`, of all eleven.

`main` carries the provisional version `1.1.0-dev`, with `slang-src` at `1.1.0-dev.slang.2026.23.1.0.g2cce5d213`. A provisional version is never published, and a change that needs a minor or a major release raises it in the same change (TOOL-37 of `docs/design/tooling.md`).

The crates follow Semantic Versioning within the limits of ARCH-41 of `docs/design/architecture.md`, which each crate states in the section `# Stability` of its documentation.

### Milestones

Section 15 of `docs/design/architecture.md` defines each milestone and its exit criteria. All are complete except M12, M13, M20, and M21:

- M0, tooling and skeleton: the recipes, the hooks, the custom checkers, and CI.
- M1, the binding generator and `slang-compiler-sys`.
- M2, the safe crate `slang-compiler` and the example `compile-and-reflect`, without the custom file system.
- M3, compute kernels in `slango` and the example `compute-kernel`.
- M4, render pipelines in `slango` and the example `windowed-renderer`.
- M5, `slang-slint` and the example `shader-playground`.
- M6, `slango-macros`, its generator `slango-codegen`, and the example `typed-kernel`.
- M7, the rework of the native crates: every build generates the bindings, and the Cargo feature `vendored` builds Slang and its SPIR-V optimizer from source.
- M8, the first release, with the wgpu backend of `slango` behind the default feature `wgpu` and the documentation on GitHub Pages.
- M9, `slang-rhi-sys`, `slang-rhi`, and additive reflection.
- M10, the opt-in backend `rhi` of `slango`.
- M11, the second release.
- M12, hull, domain, and geometry stages, is deferred until slang-rhi supports tessellation on Vulkan and Direct3D 12 (Section 15.15 of `docs/design/architecture.md`).
- M13, mesh shading, is deferred because it has a lower priority (Section 15.16 of that design).
- M14, ray tracing in `slang-rhi` and in the backend `rhi` of `slango`, and the example `path-tracer`.
- M15, the CUDA device, with OptiX, and the CPU device, behind the features `cuda`, `optix`, and `cpu`.
- M16, calls of plain Slang functions, automatic differentiation, and tensors in `slango`.
- M17, neural primitives: the optimizer `Adam`, cooperative vectors, the module `slang.neural` behind the feature `neural`, and the example `fit-function`.
- M18, typed bindings of `slango-macros` for ray tracing pipelines.
- M19, link sessions of `slango`, which link user modules at run time, is implemented in `slang-compiler`, `slango`, and `slango-macros` and is in no published version.
- M20, textures of several shapes with mip levels, high dynamic range and integer formats, and writes from a shader on the backend `rhi`, is implemented in `slang-rhi`, `slango`, and `slango-macros` and is in no published version. Some of its exit criteria are open (Section 15.24 of `docs/design/architecture.md`).
- M21, bindless resources in `slang-rhi`, in the backend `rhi` of `slango`, and in the typed bindings of `slango-macros`. They exist and are in no published version. In `slango` and the typed bindings, these parts are missing and follow on a later branch: read-write texture handles, which are `RwTextureHandle` and `ResourceTable::add_read_write_texture`, and handles of textures other than a `Texture2D` of `float` values.
- M22, fences, indirect commands, timestamps, read-back without a wait, and debug groups in `slang-rhi`, batches in the backend `rhi` of `slango`, and the generated methods of `slango-macros` for batches and indirect dispatches.
- M23, spheres, linear swept spheres, and opacity micromaps, is implemented in `slang-rhi`, `slango`, and `slango-macros` and is in no published version. On OptiX, rays miss linear swept spheres built with `PREFER_FAST_BUILD` (RKB-141 of `docs/design/slang-rhi.md`). Spheres and linear swept spheres have not run on Vulkan hardware, because no Vulkan device of the development container offers them.

After M18, the recorded Slang moved to `2026.23.1`, and the answers to the reviews of the public API changed names and signatures. The section `# Changes from 0.2.0-alpha.1` in the documentation of each crate except `slang-src` lists what changed in it.

### Known Upstream Defects

The crates document the defects of other projects and do not guard against them, apart from the exceptions that the owner approved. Section 3.1 of `docs/design/slang-rhi.md` records those exceptions with their reasons. Three lists record the defects:

- The defects of Slang are the rows KB of Section 3.12 of `docs/design/slang-compiler.md`.
- The defects of slang-rhi are the rows RKB of Section 3.1 of `docs/design/slang-rhi.md`, and those of the platform under it, such as the Windows Advanced Rasterization Platform (WARP) and the NVIDIA driver, are the rows WKB of its Section 3.1.1.
- The defects of naga, the shader translator of wgpu, are the entries NKB of Section 3.5 of `docs/design/slango.md`.

`docs/upstream-reports.md` says which of them are reported and holds the drafts. The fix for NKB-4 and NKB-6 is the draft pull request <https://github.com/gfx-rs/wgpu/pull/11561>. The owner edits it and marks it ready, and no agent does either.

### Open Questions and Assumptions

The tables of assumptions and open questions in each design document are the complete list, and this file repeats none of their rows.

### What Is Not Verified

- No hardware Direct3D 12 adapter has run any test. CI uses WARP.
- The CUDA device and OptiX have run on x86_64 Linux with the NVIDIA RTX 4070 of the development container only, and never on Windows.
- No test has run on a device that offers inference with cooperative vectors without training.
- The bindings of slang-rhi for AArch64 were generated and never compiled or run (SA-21 of `docs/design/slang-compiler-sys.md`).
- The script of `publish` has never met a refusal of crates.io for its rate limit, nor run on macOS (TA-22 and TA-23 of `docs/design/tooling.md`).

Section 10.4 of `docs/design/slang-rhi.md` lists what the tests of `slang-rhi` do not cover.

### What Does Not Exist Yet

The agent MUST NOT assume that a planned crate, recipe, file, or tool exists, because an agent that builds on something absent produces code that cannot work. These do not exist:

- The custom file system of `slang-compiler`, which is deferred with no milestone assigned (Section 15.22 of `docs/design/architecture.md`, Section 8 of `docs/design/slang-compiler.md`). A user who needs one reaches Slang's file system interface through `slang-compiler-sys`.
- Tests of the `hw_gpu` tier.
- Block-compressed texture formats, which M20 can leave out, and read-write textures on the backend `wgpu` of `slango` (SLO-98 of `docs/design/slango.md`).
- On the backend `rhi` of `slango`, a resource inside a structure that is not the element of a constant buffer or a parameter block, and a constant buffer whose element is not a structure (SOQ-11 of `docs/design/slango.md`, RHQ-11 of `docs/design/slang-rhi.md`).
- slang-rhi on ARM64 Windows, which `slang-rhi-sys` refuses (RSYS-13 of `docs/design/slang-rhi-sys.md`), and on macOS, which waits for a newer metal-cpp in Slang's tree (Section 7.4 of that design).
- A recipe that builds the examples package with the feature `vendored` on the backend `wgpu`, and a `gpu` test of that build.
- A CI job that runs `check-semver-rhi`.

## Repository Layout

The root holds these files:

- `AGENTS.md`: This file.
- `CLAUDE.md`: A one-line file that imports `AGENTS.md` for Claude Code.
- `Cargo.toml`: The workspace manifest, with resolver 3, the `[workspace.package]` fields and the version that the members inherit, the workspace dependencies, and the workspace lint tables. Requirements between members are exact. Its `default-members` leave out `slang-src`, `slang-glslang-sys`, `slang-rhi-sys`, and `slang-rhi`, so a plain `cargo build` does not clone Slang or build it from source (TOOL-32 of `docs/design/tooling.md`).
- `Cargo.lock`: The lock file of the workspace.
- `LICENSE-APACHE`, `LICENSE-MIT`, `LICENSE-APACHE-LLVM`, `LICENSE-GPL`: The licence texts, each held once. Each package directory holds relative symbolic links to the texts of its own licence, so a release is packaged on Linux or macOS (TOOL-33 of `docs/design/tooling.md`).
- `README.md`: The root README, which is the project page on GitHub. The `README.md` in each crate directory is the page of the crate on crates.io (Section 6 of `docs/writing-readmes.md`).
- `justfile`: The recipes, in the groups `checks`, `ci`, `git`, `release`, and `rust`, and the variables that hold their lists of packages and features (Section 3 of `docs/design/tooling.md`).
- `clippy.toml`, `deny.toml`, `taplo.toml`, `typos.toml`, `.config/nextest.toml`: The tool configuration (Section 4.3 of the coding standard, Sections 3.1, 4, and 8 of `docs/design/tooling.md`). `deny.toml` ignores advisories and accepts licences by the owner's decisions, which Section 8 records with the reasons.
- `.pre-commit-config.yaml`: The `pre-commit`, `commit-msg`, and `post-merge` hooks.
- `.claude/settings.json`: The recipes that Claude Code runs without asking, and the hook that runs the prose checker after every edit of a Markdown file or a Rust file.
- `.editorconfig`, `.gitattributes`, `.gitignore`: The editor settings, LF line endings on every platform, and the ignored files.

### Crates

Each crate has its crate-level documentation in `src/lib.rs`. A build script keeps its logic in a file of its own, which the tests include as well (SYS-8 of the coding standard). In the native crates, that logic is behind a trait `Host`, which `system.rs` implements on the real system and the tests on a fake.

- `crates/slang-bindgen/`: The library modules `parse`, `rules`, `check`, `emit`, `probe`, `model`, and `error`, and the thin binary `src/main.rs`. `rules` holds the rule sets `SLANG` and `SLANG_RHI`, and `shim/` holds the headers that replace the system headers during a parse. The tests that parse headers compile for Linux only.
- `crates/slang-src/`: `recorded.rs` with the recorded commit, build tag, and clone entry, and the build script in `build.rs`, `source.rs`, and `system.rs`. The tests are in `tests/slang_src/`.
- `crates/slang-compiler-sys/`: The build script in `build.rs`, `route.rs`, which holds both routes, and `system.rs`. `src/lib.rs` includes the generated bindings and holds `BuildInfo`, `Linkage`, `TargetSupport`, and `BUILD_INFO`. The tests are in `tests/sys/`.
- `crates/slang-glslang-sys/`: The wrapper project and the loader shim in `native/`, and the build script in `build.rs`, `build_logic.rs`, and `system.rs`. The tests are in `tests/glslang/`.
- `crates/slang-rhi-sys/`: The wrapper project `native/CMakeLists.txt` and the build script in `build.rs`, `build_logic.rs`, and `system.rs`. The tests, with those of the ABI probe and of the raw compute, ray query, and bindless paths, are in `tests/rhi_sys/`.
- `crates/slang-compiler/`: The safe compiler API. These modules hold what the others depend on:
  - `owned` holds the owning interface pointer, the only code that adds or releases a reference.
  - `guard` holds the Slang call guard and `abort_on_exception`.
  - `mapping` holds the one function that maps every failure signal of Slang to an `ErrorKind`.
  - `strings` holds the one conversion of text for Slang.
  - `fake` holds the fake of the Slang interfaces that the unit tests run against under Miri.
  - `reflection` is the public module of reflection, with its private modules under `src/reflection/`.
  - The other modules each hold the wrappers and settings that their names say, such as `session`, `module`, `component`, `options`, `enums`, and `cooperative`.

  The tests that call Slang are in `tests/compiler/`.
- `crates/slang-rhi/`: The safe API over slang-rhi. These modules hold what the others depend on:
  - `owned` holds the owning interface pointer.
  - `guard` holds the per-thread guard and the abort guard.
  - `instance` holds the one lock around the process-wide instance of slang-rhi.
  - `callback` holds the debug callback object, which the crate never frees.
  - `lookup` holds the lookup of shader offsets through reflection.
  - `parameters` refuses a bind that leaves a needed parameter unset, and finds the descriptor handles that a program declares.
  - `buffer_handles` holds the record of the handles in the contents of a buffer.
  - `query` holds the unsafe calls on query pools that timestamps, read-backs, and compacted sizes share.
  - `error` holds the error type, the mapping of result codes, and the checks of a feature, a device type, and the device of an object.
  - `fake` holds the fake that the unit tests run against under Miri.
  - The other modules each hold one wrapper with its checks and its unsafe calls, such as `device`, `compile_session`, `buffer`, `texture`, `shader_object`, `render_pass`, `acceleration`, `ray_tracing`, and `cooperative_vector`.

  The tests on a device are in `tests/rhi/`, whose module `gpu` has a submodule for each subject.
- `crates/slango/`: The high-level library.
  - The shared modules under `src/` hold the public types and the shared checks. They name no backend item and hold no backend `cfg`.
  - `src/wgpu_backend/` and `src/rhi_backend/` are the private backend modules. The crate root imports the one of the build as `backend` (SLO-34 of `docs/design/slango.md`, SIMP-2 of the coding standard). `src/rhi_backend/indirect.rs` also holds the public indirect methods of `Call` and `Draw`, which exist only with the feature `rhi`.
  - `src/wgpu_30.rs` is the public module for the exchange of objects with wgpu, behind the feature `unstable-wgpu-30`.
  - `src/__private.rs` and `src/__private/` are the hidden interface for the code that `slango-macros` generates.
  - `src/function/` generates and caches the kernels of function calls, `src/layout/` walks the reflection of a program, and `src/marshal/` writes the bytes of a call.
  - `build.rs` and `neural_source.rs` embed `slang.neural` with the feature `neural`.
  - The tests on a device are in `tests/slango/gpu/`, and their shaders in `tests/slango/shaders/`. A shader file that does not compile alone goes into the subdirectory `included/`, because one test compiles every file directly under `shaders/`.
- `crates/slang-slint/`: The modules `device`, `view`, and `error`, with the tests in `tests/slang_slint/`.
- `crates/slango-codegen/`: The modules `emit`, with its submodules `handles`, `ray_tracing`, `structs`, and `types`, `names`, and `error`. `tests/codegen/` compares the generated code with `insta` snapshots.
- `crates/slango-macros/`: The macro in `src/lib.rs`, and the build script in `build.rs` and `instructions.rs`, which sets the rpath of the macro library. `tests/macros/` holds the trybuild cases under `ui/` and shaders that the examples package also compiles.

### Examples

`examples/` is the unpublished package `slang-rust-examples`. Its programs are under `src/bin/`, the modules that several of them include with `#[path]` are under `src/shared/`, and their shaders are under `shaders/`.

Its tests are in the binary `tests/examples/`, which also runs the generated code of `slango-macros` on the backend of the build. The target `tests/includes/` compiles only in a nested build, which the test of a shader that includes files starts and expects to fail.

A user runs the examples from the workspace root with these commands. Those without the feature `vendored` need the Slang library on the library path, and all but the first need a driver of a graphics processing unit (GPU) or a software driver:

```sh
cargo run -p slang-rust-examples --bin compile-and-reflect -- examples/shaders/scale.slang
cargo run -p slang-rust-examples --bin compute-kernel -- examples/shaders/saxpy.slang
cargo run -p slang-rust-examples --bin typed-kernel
cargo run -p slang-rust-examples --bin windowed-renderer -- examples/shaders/textured-quad.slang
cargo run -p slang-rust-examples --bin shader-playground -- examples/shaders/playground.slang
cargo run -p slang-rust-examples --bin fit-function
cargo run -p slang-rust-examples --no-default-features --features rhi,vendored --bin path-tracer
cargo run -p slang-rust-examples --no-default-features --features rhi,vendored --bin fit-function -- --mode cooperative
```

`shader-playground` needs `SLINT_WGPU_CPU=1` on a software adapter. `path-tracer` needs a device with ray tracing, and the mode `cooperative` a Vulkan device that trains with cooperative vectors. No recipe runs an example by itself, but the tests run them.

### Documents

- `docs/writing-documentation.md`: The normative writing guide.
- `docs/writing-readmes.md`: The normative guide to the READMEs, which says where each fact for users lives.
- `docs/avoiding-claudelish.md`: The normative guide against the prose habits of text written by large language models, with the specification of the phrase check.
- `docs/rust-coding-standards.md`: The normative Rust coding standard, with the lint and tool configuration.
- `docs/rust-references.md`: The external sources behind the coding standard, with a topic index.
- `docs/upstream-reports.md`: The to-do list of bug reports to make to upstream projects (Hard Rule 14).
- `docs/design/architecture.md`: The crates and their layering, how Slang is obtained, the examples, the test tiers, platform support, publishing, and the roadmap.
- `docs/design/tooling.md`: The toolchain configuration, the recipes, the hooks, the custom checkers, CI, the dependency policy, the release procedure, and the requirements on the container image.
- `docs/design/<crate-name>.md`: The design of each crate. `slang-compiler-sys.md` also covers `slang-bindgen`, and `slango-macros.md` also covers `slango-codegen`. Each states the facts about other projects that the crate relies on, its rules, its tests, and its open questions.

### Workflows and Scripts

- `.github/workflows/ci.yml`: The CI workflow (Section 7 of `docs/design/tooling.md`).
- `.github/workflows/documentation.yml`: The workflow that builds the hosted documentation and deploys it to GitHub Pages on a push of a tag that matches `v*` (Section 7.5 of that design).
- `scripts/`: The scripts that the recipes and hooks run. Section 6 of `docs/design/tooling.md` specifies the custom checkers, and its Section 9 the scripts of the release. `scripts/fixtures/` holds the cases of each checker's self-test, and `scripts/prose-wordlist.txt` and `scripts/prose-phrases.txt` hold the lists of the prose checker.

### Local Directories

Git ignores `target/`, `.worktrees/`, `.code-review/`, and `.idea/`. The recipes use these directories under `target/`:

- `target/vendored`: The vendored recipes, the rhi recipes, `check-semver-rhi`, and `doc-site`. Its shared folder `slang-src/` holds the clone of Slang and the built native libraries.
- `target/miri-rhi`: `check-miri-rhi`, with a clone and a native build of its own.
- `target/semver-checks`: The crates and baselines of `check-semver`.
- `target/slang-bindgen`: The bindings that `check-slang-call-guard` writes, which an agent can read.
- `target/package` and `target/publish-dry-run.commit`: The packages of `check-package` and the record of `publish-dry-run`.

## Technology Decisions

`docs/design/architecture.md` is authoritative for the architecture, `docs/design/tooling.md` for the toolchain, the recipes, CI, and the container image, and the design document of each crate for that crate. Each prevails wherever this section disagrees with it.

### The Crates

- `slang-src` obtains the Slang source tree for a vendored build and exports its path. Its build script is the only code of the workspace that reaches the network during a build (ARCH-35).
- `slang-bindgen` is the binding generator. It parses the headers of Slang and of slang-rhi with libclang and returns the raw bindings as text.
- `slang-compiler-sys` holds the raw bindings to Slang, which its build script generates in every build from the headers of the Slang that it links, and records that Slang in `BUILD_INFO`.
- `slang-glslang-sys` builds slang-glslang from the tree of `slang-src` and holds the in-process loader through which a statically linked Slang optimizes SPIR-V.
- `slang-compiler` is the safe compile and reflection API, with no GPU dependency. With its feature `vendored`, it installs the loader of `slang-glslang-sys` on every global session that it creates.
- `slang-rhi-sys` builds slang-rhi, the render hardware interface of Slang, from the same tree and generates its raw bindings.
- `slang-rhi` is the safe API over slang-rhi: compute, rendering, ray tracing, opacity micromaps, cooperative vectors, device addresses, bindless resources, fences, indirect commands, timestamps, read-back, and debug groups.
- `slango` is the high-level library, with a feature set like SlangPy. It runs kernels, calls plain Slang functions over tensors, computes gradients, trains, draws, and traces rays, and on the backend `rhi` it submits commands in batches.
- `slango-codegen` holds the generator of `slango-macros`, so that a build script and tests can call it.
- `slango-macros` holds the procedural macro `shader!`, which compiles a Slang file while the calling crate builds and generates typed bindings to its kernels and, on the backend `rhi`, to its ray tracing pipelines.
- `slang-slint` shows what a `slango` render pipeline draws in a Slint user interface, permanently on wgpu only.

The API documentation of each crate is the detailed record of its public API.

### Rules That Bind a Change

These rules are easy to break, because the code compiles without them.

In `slang-compiler`, every wrapper holds the object that Slang created it from, and no wrapper, builder that holds one, reflection handle, or iterator over them is `Send` or `Sync` (Sections 5.2 and 10 of `docs/design/slang-compiler.md`).

Every call of `slang-compiler` into Slang, which is every call of a generated thunk or C function, MUST run inside `guard::abort_on_exception` as the innermost frame around that one call (SLC-32 of that design). A C++ exception that escapes Slang must abort the process before any destructor of the crate runs. The checker `check-slang-call-guard` enforces where each call sits, and Section 6.9 of `docs/design/tooling.md` lists the cases that stay a judgement rule.

The abort guard is frozen. It consists of the unwinding ABIs of the generated declarations, `abort_on_exception`, and the checker. It exists only to give a defect of Slang a defined outcome (Hard Rule 14), so the agent MUST NOT extend it with audits of which functions of Slang throw, new tests of an abort, or new "Aborts" paragraphs.

When a change would have to modify the abort guard, the agent MUST remove it instead, by returning the declarations to non-unwinding ABIs and making the calls direct (Section 11.6 of `docs/design/slang-compiler.md`).

Slang reads some compiler options only from the target descriptor and others only from the session. `SessionBuilder::build` therefore fills four settings of each target descriptor from the target's options, otherwise from the session's, and refuses the four session-only options in the options of a target (SLC-6 and SLC-31 of that design).

In `slang-rhi`, slang-rhi checks nothing unless its debug device is on. The checks that keep the safe interface within valid use of the graphics API therefore belong to the crate, and they are not guards against defects (RHI-20 of `docs/design/slang-rhi.md`).

In `slango`, the features `wgpu`, on by default, and `rhi` exclude each other, and with neither or both the crate does not compile (SLO-28 and SLO-29 of `docs/design/slango.md`). Section 6.5 of that design states the differences between the backends.

Every type of `slango` that holds a GPU object or sets up a call, such as `Buffer<T>`, `Call`, and `Trace`, is neither `Send` nor `Sync`, through a marker field (SLO-17, CONC-9 of the coding standard). A test of a missing auto trait uses one of the two forms that CONC-9 accepts and never compares the text of a compiler diagnostic, because the text differs between Rust releases.

A change to the encoding of the layout snapshot that `slango-macros` embeds raises `ENCODING_VERSION` of `slango`, because code generated with another encoding would otherwise be misread (Section 5.3 of `docs/design/slango-macros.md`).

The feature `vendored` of `slango` does not reach the copy of Slang that `slango-macros` links, so a program without a Vulkan SDK enables `vendored` on both (Section 4.3 of `docs/design/slango-macros.md`).

`slang-slint` is under `GPL-3.0-or-later`, because it depends on Slint (Section 4.2 of `docs/design/slang-slint.md`). `deny.toml` accepts `GPL-3.0-only` for every crate, so a reviewer checks that no crate under a permissive licence depends on a crate under the GPL (TOOL-34 of `docs/design/tooling.md`).

### Bindings

The generator writes the `#[repr(C)]` vtable structs, UUID constants, and thunks through which Rust calls the interfaces of Slang in the style of the Component Object Model (COM). Every named C++ enumeration becomes a `#[repr(transparent)]` integer newtype with associated constants, never a Rust `enum`. The bindings support 64-bit targets only.

The generated declarations use unwinding ABIs. A callback type and every function that Rust implements for a vtable stay non-unwinding, so that a Rust panic never unwinds into Slang. FFI-7 of the coding standard states the one exception.

A method that passes or returns a C++ aggregate by value is never declared with that signature, because its ABI is not that of a C function. Its slot is a placeholder, and the generator writes a C++ wrapper function for each such method that the crates need (FFI-12 of that standard).

### How Slang Is Obtained

The crates target the Slang that ships in the latest stable LunarG Vulkan software development kit (SDK). The recorded Slang is `2026.23.1`, the Slang of Vulkan SDK 1.4.370.0. `slang-src` records its commit and build tag, and the CI configuration records the SDK version.

No recorded version gates a build. `slang-compiler` compares the loaded Slang with `BUILD_INFO` at run time (ARCH-34), and the crates are written and tested against the recorded Slang only, so another Slang is best effort (ARCH-31).

Slang is obtained in one of two ways (Section 4 of `docs/design/architecture.md`):

- By default, the dynamic route links the Slang of an installed Vulkan SDK at `VULKAN_SDK`.
- The opt-in Cargo feature `vendored` builds Slang from the tree that `slang-src` clones and links it statically. The clone and the built libraries live in a shared folder in the Cargo target directory. The crates of slang-rhi and the feature `rhi` of `slango` always use this route.

No environment variable selects the route, the build never falls back from one route to the other, and there is no prebuilt download. The recipes pass an explicit list of features and never `--all-features`, which would enable both backends of `slango` and start a vendored build.

### Platforms

The crates of the dynamic route, and the vendored build of Slang, support Linux, Windows, and macOS. slang-rhi builds with Vulkan on Linux with the GNU C library, and with Direct3D 12 on x86_64 Windows with the Microsoft toolchain. A program that creates a pipeline on Windows provides `dxcompiler.dll` at run time.

The opt-in features `cuda`, `optix`, which implies `cuda`, and `cpu` of `slang-rhi-sys`, `slang-rhi`, and `slango` add the CUDA device and the CPU device. `slang-src` keeps the headers of OptiX at version 9.0, because the slang-rhi of the recorded Slang does not compile with the version that Slang names.

### Toolchain and Licences

Development uses the latest stable Rust toolchain, edition 2024, and Cargo resolver 3. The minimum supported Rust version (MSRV) is 1.99, which `check-msrv` verifies. The nightly toolchain serves only checkers such as Miri and never builds the crates.

The `-sys` and `-src` crates have the licence of Slang, `slang-slint` has `GPL-3.0-or-later`, and every other crate has `MIT OR Apache-2.0` (Section 13 of `docs/design/architecture.md`).

### Test Tiers

A test that needs any GPU adapter sits in a module named `gpu`, which also runs on lavapipe, the software implementation of Vulkan, and on WARP. A test that needs a hardware GPU sits in a module named `hw_gpu`, and a test that calls native code or starts a process in a module named `ffi`. Miri skips all three.

A test that finds no adapter fails and never skips silently. The exceptions are the tests of ray tracing, of the CUDA device, of cooperative vectors, and of bindless resources, which print one line and skip on a device without the feature. An environment variable for each kind turns the skip into a failure (Section 14.2 of `docs/design/tooling.md`), except for these tests, whose skip stays a skip:

- A test of spheres, linear swept spheres, or opacity micromaps on a Vulkan or D3D12 device without that feature (ARCH-82 of `docs/design/architecture.md`, which the owner has yet to confirm).
- Three tests that read buffers through handles in closest-hit and miss shaders, on an old WARP (ARCH-83 of that design). The Windows runner of CI has such a WARP.

### Publishing

Nothing is published without the owner's explicit go-ahead, and only the owner publishes, with a token that never enters the repository, CI, or an agent's environment (Section 9 of `docs/design/tooling.md`).

docs.rs is not supported, because it builds without network access and the crates need libclang and either a Vulkan SDK or a clone of Slang. The documentation workflow hosts the documentation of each release on GitHub Pages. Only that workflow deploys the site, because a site built elsewhere names the absolute build path of its machine (TOOL-49 of that design).

### The Development Container

The development container provides this environment, whose requirements Section 10 of `docs/design/tooling.md` lists:

- Rust stable, the default toolchain, with Clippy, rustfmt, rust-src, and llvm-tools.
- A nightly toolchain with Miri and rust-src, used only for checkers.
- cargo-nextest, cargo-deny, cargo-insta, cargo-expand, cargo-semver-checks, cargo-hack, cargo-machete, cargo-llvm-cov, the bindgen command-line interface (CLI), typos, taplo, actionlint, `just`, pre-commit, shellcheck, `gh`, CMake, Ninja, Python 3, and libclang.
- GitHub's Secure Shell (SSH) host keys in the known hosts file.
- The Vulkan SDK 1.4.370.0 at `$VULKAN_SDK`, with the headers of Slang under `include/slang` and its library under `lib`. The recipes put that directory on the library path themselves, because a process that no login shell started may lack it.
- The Slang source tree at `/opt/slang`, at the commit of the SDK's Slang with every submodule. It is source for reading only, and no recipe reads it.
- Two Vulkan devices, an NVIDIA RTX 4070 and lavapipe.
- The CUDA 13.5 toolkit.
- The development files of fontconfig, which a Linux build of the workspace needs for Slint.

CI installs the latest version of each tool on its runners, so a tool version there can differ from the one in the container.

## Development Workflow

A change starts with the section of the design document that covers it: `docs/design/architecture.md` for the architecture and the roadmap, and the crate's own design document for the crate. Work on the code of a milestone starts only once its design exists. When it does not exist yet, writing it is the first task of the milestone.

Before it writes Rust, the agent reads the sections of the coding standard that Section 1.2 of that standard names. The agent makes the change in a worktree, as Hard Rule 11 requires, runs the checks in Validating Changes, and fixes whatever they report. The agent updates the documentation as Hard Rule 1 requires before it considers the change done.

`just hooks-install` installs the git hooks once per clone. At commit time, they run the fast checks for the kinds of files that changed, and after a merge they run `just worktree-prune` (Section 5 of `docs/design/tooling.md`).

Commits are small, and each holds one group of logically related changes, because a later reader reads history one commit at a time. The subject line is in the imperative mood, such as `Add the safe compiler session`, and the body says why the change was made.

### CI

The CI workflow runs on every push to `main`, every push to a branch that matches `feature/**`, and every pull request. The project opens no pull requests, so a push of a feature branch starts one run. A new push to the same branch cancels the earlier run, and no run on `main` is cancelled, so the agent reads the run of the last commit and never an earlier one.

Every check in every job is a `just` recipe, so a failure in CI has the same command to reproduce it in the container. Section 7 of `docs/design/tooling.md` specifies the jobs.

These facts explain results of CI that the change did not cause or that a run in the container does not show:

- GitHub sometimes cancels a job before any step runs, most often on macOS, with the annotation "The job was not acquired by Runner of type hosted even after multiple attempts". That is a lack of runners and not a failure of the change, so the agent reruns the job and waits for it.
- No step of the Windows job `vendored` exports the developer environment of the Microsoft toolchain. With it, rustc takes `link.exe` from `PATH`, where it finds the `link` of Git first. The build scripts find the compiler themselves (SCS-68 of `docs/design/slang-compiler-sys.md`).
- A path on Windows has a length limit, which the clone of Slang nearly reaches. The name of the clone entry is short for that reason, and the agent does not lengthen it (Section 3.5 of `docs/design/slang-src.md`).
- WARP has defects that crash or fail a test for no fault of the change (Section 3.1.1 of `docs/design/slang-rhi.md`).
- The DirectX Shader Compiler (DXC) requires `[raypayload]` on the payload structure of a ray tracing shader from shader model 6.7 on. Such a shader passes on Vulkan without it.
- `check-deny` fetches the advisory database on every run, so a new advisory fails the run of a branch that changed no dependency (Section 8 of `docs/design/tooling.md`).
- No hosted runner has a CUDA device, cooperative vectors, spheres, or linear swept spheres, and lavapipe has no opacity micromaps, so the agent tests them in the development container.

### Merging

The agent verifies a branch in CI before it merges the branch, with these steps, which Section 14.7 of `docs/design/tooling.md` specifies:

1. It pushes the branch with a plain push, which starts one run for the last commit of the branch.
2. It reads the run for that exact commit from the run itself, with these commands, in which `<branch>` and `<id>` are placeholders. The first prints the identifier, status, conclusion, and commit of the latest run of the branch, and the second prints each job of the run with its conclusion:

   ```sh
   gh run list --branch <branch> --limit 1 --json databaseId,status,conclusion,headSha
   gh run view <id> --json jobs
   ```

3. It runs `just merge <branch>` only when the run's `headSha` is the last commit of the branch, its conclusion is `success`, and every job succeeded.

The agent reads the run itself and never the exit status of a command whose output is piped into another program. The exit status of a pipeline is the status of its last program, so it says nothing about the run, and a failing commit has reached `main` that way.

`just merge BRANCH` squash-merges the branch onto `main` from the main checkout with the subject and body of every commit in the message. It then removes the worktree and the branch, pushes `main`, and deletes the branch on `origin` when its tip there is part of the squash. `just worktree-prune` removes branches that were squash-merged some other way.

A branch with several work-in-progress commits is merged through a fresh branch, because `just merge` builds the message from every commit. The agent creates a new branch from `main` that holds the identical tree of the verified branch as one commit with the final message, and runs `just merge` on it. The fresh branch holds the tree that CI verified only when the verified branch contains the current `main`.

No pushed history is rewritten. After a merge through a fresh branch, the agent checks that `main` holds the tree of the branch that it pushed for CI, and then deletes that branch on `origin`.

### Review

The `review` skill runs the code-review workflow on a branch, writes its report under `.code-review/`, and reads this file as the project rules. The workflow does not find design documents by itself, so the agent passes the path of the design document as an explicit argument, such as `docs/design/<name>.md`.

A reviewer checks judgement rules only, as Hard Rule 4 requires. The agent MUST fix every finding labelled Important before the merge, because such a finding is a defect that would reach `main`. The agent defers the nits and lists them in its report.

## Validating Changes

The agent runs the checks that match what changed, and `just check` before every merge. Section 3.2 of `docs/design/tooling.md` lists every recipe, and its Section 14.4 says what a failure of each one means and what to do.

```sh
just check
```

Section 3.3 of that design lists the recipes that `just check` runs. It needs network access for the advisory database, the nightly toolchain for Miri, a Vulkan SDK at `VULKAN_SDK`, libclang, and a GPU adapter, for which lavapipe is enough. It never builds Slang from source, so it covers neither `slang-src`, `slang-glslang-sys`, `slang-rhi-sys`, and `slang-rhi` nor the backend `rhi` of `slango`.

This table names the recipes for each kind of change. The sections after it state what the slower ones need:

| Change | Recipes |
| --- | --- |
| Any Rust code | `fmt`, `check-rust` |
| API documentation | `check-doc`, `check-doctest`, `check-prose`, `check-doc-headings` |
| Unsafe code of `slang-compiler` | `check-miri` |
| Unsafe code of `slang-rhi` | `check-miri-rhi` |
| `slang-rhi-sys`, `slang-rhi`, `slango`, `slango-codegen`, `slango-macros`, the examples, `slang-bindgen`, or the submodules of `slang-src` | `check-rhi`, `test-rhi` |
| Barriers or the recording of commands in `slang-rhi` or `slango` | `test-rhi-validation`, with the limits that Section 3.1 of `docs/design/tooling.md` states |
| `slang-src`, a build script, the loader, or a forward of the feature `vendored` | `check-vendored`, `test-vendored`, `check-vendored-shared-folder` |
| A manifest | `check-deny`, `check-unused-deps`, `check-toml`, and `check-package` once committed |
| Cargo features | `check-features`, `check-feature-docs` |
| Something that may need a newer toolchain | `check-msrv` |
| The public API | `check-semver` |
| A Markdown file | `check-prose`, `check-typos` |
| A workflow | `check-workflows`, `check-workflow-pins` |
| A shell script or a recipe | `check-shell` |
| A custom checker, `scripts/rust_lexer.py`, or its fixtures | The self-test of the checker, such as `check-prose-self-test` |
| A script or recipe of the release | `release-scripts-self-test` |
| Code, configuration, or a rule table of a document | `check-doc-references` |
| An exception for `unsafe_code`, `miri_packages`, or the workspace members | `check-miri-packages` |

Most checkers of files take the paths to check, for example:

```sh
just check-prose docs/rust-coding-standards.md
```

### Tests

These recipes run the tests of each tier on the default route:

```sh
just test
just test-gpu
just test-hw-gpu
```

`test` runs the tests that need no adapter, `test-gpu` adds the `gpu` tier, and `test-hw-gpu` adds the `hw_gpu` tier, which has no test yet.

The agent runs tests through the recipes, which put `$VULKAN_SDK/lib` on the library path. A test binary that starts without it stops before any test runs, with "error while loading shared libraries". Without `VULKAN_SDK` or libclang, the build script of `slang-compiler-sys` stops the build with an error that says what to install (Section 18.4 of `docs/design/slang-compiler-sys.md`).

To run the `gpu` tests on lavapipe instead of the NVIDIA adapter, set `VK_DRIVER_FILES` to the file `lvp_icd.json` of lavapipe. The NVIDIA driver still lists the CUDA device then, so set `CUDA_VISIBLE_DEVICES` to the empty string to hide it as well.

No recipe regenerates or checks generated bindings, because none is checked in. To read the bindings of the host target, run `check-slang-call-guard`, which writes them to `target/slang-bindgen/bindings.rs`.

### Vendored Build

```sh
just check-vendored
just test-vendored
just check-vendored-shared-folder
```

The first two lint, document, and test the crates of the vendored route in `target/vendored` with `VULKAN_SDK` removed, and check the forwards of the feature `vendored` in commands of their own, because Cargo unifies the features of one command. They fail on any warning.

Their first run in a target directory clones Slang and builds it from source, which takes several minutes and needs git, network access, libclang, CMake 3.22 or later, Ninja, a C++20 compiler, and Python 3. Later runs need no network access. A change of the compiler, of a variable that CMake reads, or of the recorded commit builds the libraries again.

`check-vendored-shared-folder` builds nothing. It checks that the shared folder holds exactly the clone that `just recorded-slang` names, so a clone that an earlier recorded commit left there fails it until it is removed.

### slang-rhi and the Backend `rhi`

```sh
just check-rhi
just test-rhi
```

These recipes lint, document, and test the crates of slang-rhi, then `slango` with `rhi`, and then the examples package on that backend, with the opt-in features that the `justfile` names. They build in `target/vendored`, run on Linux and on x86_64 Windows, and are not part of `just check`. They need what the vendored recipes need, and `test-rhi` also needs a Vulkan adapter on Linux and `dxcompiler.dll` on `PATH` on Windows.

A change to a shared module of `slango` needs `test-rhi` as well as `just check`, because each build compiles one backend. A change to `slang-bindgen` needs it too, because both rule sets share one generator.

In the development container, the agent sets the four variables that turn a skipped test into a failure, so that no test of ray tracing, CUDA, cooperative vectors, or bindless resources skips unnoticed on the NVIDIA adapter, unless ARCH-82 allows it (Test Tiers):

```sh
SLANG_RUST_REQUIRE_RAY_TRACING=1 SLANG_RUST_REQUIRE_CUDA=1 SLANG_RUST_REQUIRE_COOPERATIVE_VECTORS=1 SLANG_RUST_REQUIRE_BINDLESS=1 just test-rhi
```

`test-rhi` runs every command after a failing one and names each failed command at the end.

### Miri

```sh
just check-miri
just check-miri-rhi
```

Miri runs only on the crates that hold unsafe code that it can execute (TEST-12 of the coding standard). `check-miri` runs the unit tests of `slang-compiler` and is part of `just check`. `check-miri-rhi` runs those of `slang-rhi`, on Linux only and outside `just check` and CI. Its first run clones and builds Slang again in `target/miri-rhi` and can take a quarter of an hour.

### Public API

```sh
just check-semver
just check-semver-rhi
```

Both run cargo-semver-checks against the last release on crates.io and need network access. `check-semver` checks the crates of the dynamic route, and CI runs it. `check-semver-rhi` checks `slang-rhi` and `slango` on the backend `rhi`, runs on Linux only, and builds Slang and slang-rhi for each crate and each baseline. CI does not run it, so an agent runs it before every release (TOOL-64 of `docs/design/tooling.md`).

Both fail on a breaking change that the version does not allow. Section 9.3 of that design lists the changes that no tool sees, such as those of the generated code, which a reviewer checks.

### Release

Section 9.6 of `docs/design/tooling.md` orders the recipes of a release:

- `check-package` and `publish-dry-run` check the packages. Cargo packages only a committed tree, so they run after the commit, on Linux and macOS only. The dry run builds Slang in `target/`.
- `doc-site` builds the hosted documentation in `target/vendored/doc`, for reading only.
- `check-release` checks a release on crates.io and the hosted site after it.
- `release-scripts-self-test`, which `just check` runs, reaches neither crates.io nor GitHub. It needs `just` on `PATH`, and the other programs that it uses in `/usr/bin` or `/bin`.

An agent MUST NOT run `publish` or `yank`, which only the owner runs, with a token (TOOL-46 of that design), and MUST NOT run `tag-release` without the owner's explicit go-ahead in the current session (TOOL-44). Each of them acts in public, and a published version can never be overwritten or deleted.

### Other Recipes

- `check-features`, `check-msrv`, `check-semver`, and `coverage` run in CI and outside `just check`. `coverage` writes its report to `target/lcov.info`.
- `check-vulkan-sdk` checks that the SDK at `VULKAN_SDK` provides the recorded Slang.
- `recorded-slang` prints the recorded commit, its build tag, and the name of its clone entry.
- `install-vulkan-sdk` is for CI only and refuses to run elsewhere.

## Documentation Maintenance

Hard Rule 1 is the rule an agent is most likely to skip, because the code works without it. After every change, and before it reports the change complete, the agent MUST re-read and correct these documents, once each, because a stale document misleads the next agent:

1. The design document of each crate or tool that the change alters, including its design content, its assumptions and open questions, and, for `slang-compiler`, `slang-rhi`, and `slango`, its list of known upstream bugs, together with the entry in `docs/upstream-reports.md` of each defect in it that should be reported. Progress and status are recorded only in Project Status of this file, never in a design document (Section 3.6 of the writing guide).
2. Every statement in another document that the change makes false, which the agent finds by searching for the names that the change touches. `README.md`, the architecture design, the tooling design, and this file change only as Hard Rule 1 states. This includes the README of each crate that the change alters, which is the crate's page on crates.io, and every pointer in a README that the change makes false, as RDM-33 of `docs/writing-readmes.md` requires.
3. `docs/rust-coding-standards.md` with its Appendix A, `docs/rust-references.md`, `docs/writing-documentation.md`, `docs/writing-readmes.md`, or `docs/avoiding-claudelish.md`, only when the change alters a rule, a lint, a tool, a source, or a documentation convention.
4. The Date field of the metadata table of each document the change touched.

## Contribution Policy

The project is developed by its owner with coding agents, under the rules in this file. It has no contribution policy yet.

The project opens no pull requests for now, and a pull request from a fork runs CI with a read-only token and no secrets. A future contributing policy may require disclosure of artificial intelligence (AI) usage in pull request descriptions.

## References

- [RFC2119] Bradner, S., "Key words for use in RFCs to Indicate Requirement Levels", BCP 14, RFC 2119, March 1997, <https://www.rfc-editor.org/info/rfc2119>.
- [RFC8174] Leiba, B., "Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words", BCP 14, RFC 8174, May 2017, <https://www.rfc-editor.org/info/rfc8174>.
