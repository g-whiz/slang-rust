# `slang-slint` Design

| Field | Value |
| --- | --- |
| Status | Draft |
| Date | 2026-12-27 |
| Applies to | `crates/slang-slint` and the Slint example |

## Abstract

This document specifies milestone M5: the crate `slang-slint`, which shows what a `slango` render pipeline draws inside a Slint user interface, and the Slint example. It starts from the facts about Slint 1.18 and 1.19 with wgpu 30 that the design relies on, such as how Slint and `slango` share one device. On those facts it defines a minimal view that hands a texture to Slint as an image, and two functions through which Slint creates a device that `slango` can use.

## 1. Introduction

### 1.1. Problem

Slint draws its user interface with its own renderer and gives an application no surface of its own. A program that wants a Slang shader to draw part of a Slint window must create the GPU content on the device that Slint renders with, in a texture format that Slint accepts.

It must hand that content to Slint as an image, replace it when the element changes size, and request each frame. Slint's default device lacks what `slango` needs, and a mismatch shows only at run time.

### 1.2. Purpose

`slang-slint` lets a Rust program show what a `slango` render pipeline draws in an ordinary Slint `Image` element, with the shader parameters set by name through the draw of `slango`. This document implements Section 9 and milestone M5 (Section 15.8) of `docs/design/architecture.md` and meets ARCH-19 to ARCH-21. It answers the questions of that design that name this document, as SLS-1, SLS-4, and Section 9 record.

### 1.3. Audience

The primary readers are the coding agents that maintain `slang-slint` and the reviewers who check their changes. A reader is expected to know Rust and the public API of `slango` (Sections 5.3 and 9.5 of `docs/design/slango.md`). Section 2.1 defines the Slint terms that such a reader needs.

### 1.4. Scope

This document covers the view, the sharing of the device, the dependency on Slint with its licence consequences, errors, threading, tests, continuous integration (CI), and example 4 of Section 10 of the architecture design.

### 1.5. Non-Goals

M5 covers the minimal view only. These are not part of M5:

- A custom Slint element.
- A hot-reload API.
- The binding of Slint properties to shader parameters from reflection.
- A rendering notifier installed by the library.
- Input handling.
- Helpers for compute kernels.
- Multisampling.
- A colour format other than `Rgba8Unorm`.

The example reloads its shader as example 3 does, with the existing load (Section 10).

M10 adds the backend `rhi` to `slango` and changes this crate only as Sections 8 and 10 state. The crate stays on wgpu only (ARCH-20 of the architecture design, decision 4 of Section 4.6 of `docs/design/slango.md`), gets no feature `rhi`, and names a feature of `slango` that selects the backend `wgpu` (SLS-1).

The features `wgpu` and `rhi` of `slango` exclude each other (decision 5 of that section). A program that uses the backend `rhi` therefore cannot build this crate, and no `slango::Device` of that backend can reach it.

### 1.6. Defects of Third-Party Components and Trusted Input

`slang-slint` follows Hard Rule 14 of `AGENTS.md` and Section 1.6 of `docs/design/slango.md`, and applies the same stance to Slint. It does not guard against the validation message of Section 3.2 or the abort at exit of Section 3.3. Shader source and file paths are trusted input.

## 2. Requirements Language

Best Current Practice (BCP) 14 defines the key words in this section.

The key words "MUST", "MUST NOT", "REQUIRED", "SHALL", "SHALL NOT", "SHOULD", "SHOULD NOT", "RECOMMENDED", "NOT RECOMMENDED", "MAY", and "OPTIONAL" in this document are to be interpreted as described in BCP 14 [RFC2119] [RFC8174] when, and only when, they appear in all capitals, as shown here.

### 2.1. Terminology

Section 2.1 of `docs/design/architecture.md` and Section 2.1 of `docs/design/slango.md` define the terms of GPU programming that this document uses, such as adapter, device, render pipeline, texture, colour target, and depth target. This document adds these terms:

- backend selector: Slint's `BackendSelector`, through which an application chooses Slint's windowing backend and renderer and requires a graphics API before it creates a window.
- event loop: The loop in which Slint processes window events and renders frames, which `run()` starts.
- physical pixel: A pixel of the window's surface. A length in a `.slint` file is in logical pixels, and a logical pixel is the scale factor of the window times a physical pixel.
- renderer: The part of Slint that draws the user interface, such as FemtoVG on OpenGL, FemtoVG on wgpu, Skia, or the software renderer.
- rendering notifier: The callback that an application registers with `Window::set_rendering_notifier`, which Slint calls with a `RenderingState` and a `GraphicsAPI` at fixed points of rendering.
- UI thread: The thread that runs Slint's event loop.
- windowing backend: The part of Slint that creates windows and receives their events, such as the backend on winit.

## 3. Facts the Design Relies On

This section is non-normative. It states each fact about Slint, wgpu, and the platform that a later section relies on, once, with its consequence for the design.

### 3.1. Sources and Evidence

Each fact carries one of these marks:

- (run): Observed by running code with Slint 1.18.1 and wgpu 30.0.1 on x86_64 Linux with Vulkan, on lavapipe and on a hardware NVIDIA GPU, with the same result on both unless the fact says otherwise. A fact about dependencies means a run of `cargo deny` or `cargo tree`. Section 3.5 of `docs/design/slango.md` states the version of wgpu in `Cargo.lock`.
- (read): Read in the source of the named crate of Slint 1.18.1, or in the named source.
- (inferred): Concluded from other facts and not verified. Section 11 lists the assumptions on which a requirement depends.

`Cargo.lock` holds Slint 1.19.1. A fact that names version 1.19.1 was checked there. The tests of the crate pass with both versions, and so do those of the examples and a run of `shader-playground` when its `slint!` names no edition (run, on lavapipe). The edition that it names needs Slint 1.19 (Section 10).

### 3.2. Building

Slint 1.18.1 depends on wgpu 30 with its default features off and re-exports it as `slint::wgpu_30::wgpu` (read, `slint` and `i-slint-core`). With the features of Slint that SLS-1 names, the build graph holds one wgpu 30, and a device and a queue from Slint go into `slango::wgpu_30::from_device_and_queue` with no conversion (run). Slint names the features of its wgpu API `unstable-wgpu-29` and `unstable-wgpu-30`, and version 1.19.1 offers no other version of wgpu (read).

Slint's default renderer is FemtoVG on OpenGL. With the defaults plus `unstable-wgpu-30`, `run()` fails with `WGPU 30.x rendering is not supported with an OpenGL renderer` (run). The winit backend picks Skia for wgpu when Skia is compiled in, and otherwise FemtoVG on wgpu (read, `i-slint-backend-winit`).

A library that enables no windowing backend and no renderer needs the features `compat-1-18`, `std`, and `unstable-wgpu-30`, and reaches `slint::wgpu_30`, `GraphicsAPI::WGPU30`, and `BackendSelector::require_wgpu_30` with them (run). Without `compat-1-18`, an empty feature, every build of `slint` 1.18.1 and 1.19.1 stops with a `compile_error!` that demands it (read, `slint`). `i-slint-core` 1.18.1 stops with one that demands `std` or `unsafe-single-threaded` when neither is on (read, `i-slint-core`).

`compat-1-2` adds only features of the linuxkms backend to `compat-1-18` (read). `unsafe-single-threaded` gives up thread safety, as its name says, which a library cannot impose on an application (inferred).

A Linux build links `libfontconfig` through `yeslogic-fontconfig-sys` 6.0.2 of `fontique` of `i-slint-common`, found through pkg-config, so it needs the development files of fontconfig (run). This holds for the library alone, without a renderer, and the hosted Linux runner of CI lacks them (run). The build script of `yeslogic-fontconfig-sys` also runs in a documentation build, so a documentation build without fontconfig fails (run).

The build environment of docs.rs, the repository `rust-lang/crates-build-env`, lists `libfontconfig1`, `libfontconfig1-dev`, and `pkg-config` in `linux/packages.txt` on its default branch (read). docs.rs is not supported, and CI builds and hosts the documentation instead (Section 13 of `docs/design/architecture.md`), so whether docs.rs could build `slang-slint` no longer matters.

A user interface declared with the macro `slint::slint!` needs no build script (run). Slint 1.18.1 declares `rust-version = "1.92"`, and Slint 1.19.1 declares `rust-version = "1.95"` (read).

Slint 1.19 warns when a `slint!` names no edition, and `#[edition = "1.19"]` in the macro names it. The macro of Slint 1.18 does not know that attribute (run).

In a debug build, the Vulkan validation layer reports `VUID-vkCmdDraw-None-07839` from draws of Slint's FemtoVG renderer on wgpu, also when `slango` draws only once (run). That it comes from Slint and not from `slango` is inferred from that and from `slango`'s stencil state.

### 3.3. Sharing the Device

An application requires wgpu 30 with `slint::BackendSelector::require_wgpu_30`, which takes a `WGPUConfiguration`, and then calls `select()` (read, `i-slint-backend-selector`, and run). `WGPUConfiguration` is non-exhaustive. Its variant `Manual` takes an instance, an adapter, a device, and a queue, and its variant `Automatic` takes a non-exhaustive `WGPUSettings` with public fields, from which Slint creates the device (read, `i-slint-core`).

The defaults of `WGPUSettings` are `Features::empty()` and `Limits::downlevel_webgl2_defaults()`, and Slint raises only the limits of texture size to the adapter's (read). A device that Slint creates with these defaults has no features, a `max_immediate_size` of 0, and a `max_storage_buffers_per_shader_stage` of 0 (run). These are the consequences on such a device (run):

- A `slango` kernel with a `uniform` parameter of its entry point makes the load of its module fail with `Unsupported`.
- `Module::kernel` fails with `InvalidArgument` for a kernel with a storage buffer, because its count of 1 exceeds the limit of 0.
- Render pipelines with a texture, a sampler, and a uniform buffer draw.

With `Automatic`, `Features::IMMEDIATES`, and `Limits { max_immediate_size: 128, ..Limits::default() }`, the kernel with the `uniform` parameter runs and returns correct values (run). With `Manual` and a device created as `slango`'s `Device::new` creates one, Slint renders with that device and the kernel runs (run).

In a debug build in `Manual` mode, the process aborts after the event loop returns, with `fatal runtime error: thread local panicked on drop, aborting`, while the release build exits with status 0 (run).

With `Automatic`, Slint's selection refuses a CPU adapter unless `SLINT_WGPU_CPU=1` is set, with an error that names the variable (run). With `Manual`, Slint makes no such check (run).

`Window::set_rendering_notifier` takes a closure with no `Send` bound and fails with `AlreadySet` when the window has one, so a window has one notifier (read, `i-slint-core`). Slint calls it with a `GraphicsAPI`, a non-exhaustive enumeration whose non-exhaustive variant `WGPU30` holds the instance, the device, and the queue by value, and not the adapter (read).

Slint calls the notifier with `RenderingSetup` once before the first frame, with `BeforeRendering` and `AfterRendering` around each frame, and with `RenderingTeardown` once before `run()` returns (run). All these calls happen on the main thread, which runs the event loop (run).

### 3.4. The Texture Import

`slint::Image` implements `TryFrom<wgpu::Texture>`, which takes the texture by value and returns a non-exhaustive `TextureImportError` with the variants `InvalidFormat` and `InvalidUsage` (read, `i-slint-core`). It accepts a texture of `Rgba8Unorm` or `Rgba8UnormSrgb` with both usages `TEXTURE_BINDING` and `RENDER_ATTACHMENT`, and rejects every other format and usage (read, and run for both formats of `slango` and for `Bgra8Unorm`, `Bgra8UnormSrgb`, and `Rgba16Float`). Every colour texture of `slango` has both usages (Section 8.1 of `docs/design/slango.md`).

The import needs no Slint backend, window, or event loop. `Image::try_from` accepts the texture of a view in a plain test process, and `Image::to_wgpu_30_texture` returns the same wgpu texture, which wgpu compares by identity (run).

An image made from a clone of the wgpu texture of a `slango::Texture` shares the GPU texture with it. Draws into that texture appear on the next frame that Slint renders, without a new image, when a redraw is requested (run). In Slint's own snapshot of the window, an `Rgba8Unorm` texture appears byte for byte as an image of the same bytes made on the CPU, and an `Rgba8UnormSrgb` texture is decoded when sampled (run).

Nothing in wgpu or in the notifier tells the application the size of an element. `out` properties of the element's width and height, multiplied by the window's scale factor and rounded, give it. A new texture with a new image on a change then draws on (run).

An `Image` element without a size from its parent takes the size of its image, which would let the texture size feed back into the layout (inferred). An `Image` element that fills a `Rectangle` that the layout sizes avoids this (run).

### 3.5. Frames and Threads

Slint renders only when something requests a frame (run). Either of two ways drives frames (run):

- Drawing in `BeforeRendering` and calling `Window::request_redraw` in `AfterRendering`.
- A repeated `slint::Timer` of 16 ms on the UI thread that draws and requests a redraw.

`slint::Image` is neither `Send` nor `Sync`, and `wgpu::Texture` is `Send` (run, a compile check). `slango::Device` and `slango::Texture` are neither `Send` nor `Sync` (SLO-17 of `docs/design/slango.md`). Without a D-Bus session, Slint prints one line that starts `Error watching for xdg desktop settings` on standard error (run).

### 3.6. Dependencies

The licence expression of Slint's crates is `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0` (run). Section 4.2 states the option this design takes.

The library alone, with the features of SLS-1, brings seven of the crates of Slint, no crate under a BSD or BSL licence, some duplicate versions, and the advisory RUSTSEC-2026-0441 for the unmaintained `pin-utils` (run). It also brings the advisory RUSTSEC-2026-0543 for `chrono`, which is unmaintained in every version. `chrono` 0.4.46 enters through `i-slint-core`, which `slint` requires, in version 1.19.1 as well (run). Cargo resolves the lock file with every feature of every package, so the lock file also holds optional dependencies of Slint that are not built.

The windowing backend on winit and the FemtoVG renderer on wgpu, which the examples package enables for example 4, bring the rest (run). They bring crates under `BSD-2-Clause`, `BSD-3-Clause`, and `BSL-1.0` and more duplicate versions. They also bring five advisories. The first is for a vulnerability, and the other four are for unmaintained crates with no upgrade available and no vulnerability reported:

- RUSTSEC-2026-0724, for a denial of service in `zbus` 5.19, which no 5.x release fixes. Section 8 of `docs/design/tooling.md` describes it and states why the exception is acceptable.
- RUSTSEC-2026-0370, RUSTSEC-2026-0371, and RUSTSEC-2026-0372, for `zvariant`, `zbus_names`, and `zvariant_derive`. They enter through `zbus` 5.19, which `i-slint-backend-winit` requires, in version 1.19.1 as well, unconditionally on every target that is neither Windows, Apple, Android, nor WebAssembly (read). So no feature set avoids them on Linux.
- RUSTSEC-2026-0192, for `ttf-parser` 0.25. It enters through `owned_ttf_parser` and `ab_glyph` of `sctk-adwaita` 0.10, which draws the window decorations of winit 0.30 on Wayland. The feature `wayland` of `i-slint-backend-winit` turns on winit's feature `wayland-csd-adwaita`, which brings `sctk-adwaita` (read).

Cargo unifies features, so the example `windowed-renderer` is also built with it.

None of these crates enters through `slang-slint`, which enables no backend and no renderer (SLS-3). Section 8 of `docs/design/tooling.md` records each change of `deny.toml` with its reason and the owner's decisions.

## 4. Crate Structure and Dependencies

### 4.1. Package and Dependencies

SLS-1. `slang-slint` MUST depend on `slango` with its feature `unstable-wgpu-30` named in the dependency, which implies the feature `wgpu` (SLO-30 of `docs/design/slango.md`), and on `slint` with the version requirement `>=1.18, <1.20`, default features off, and the features `compat-1-18`, `std`, and `unstable-wgpu-30`, and on no other crate. Slint marks its wgpu API unstable (Section 3.2), so the range holds only the minor versions with which the tests passed. A wider one lets a minor release of Slint break the builds of users (ARCH-20).

The crate needs `slango::wgpu_30` for `device` and `View::to_image` (Sections 5.2 and 6.1). Two minor versions in the range let a program use the latest Slint or stay one version behind it.

Neither version of Slint compiles without the first two features (Section 3.2), and this answers Q-25 of the architecture design. The crate reaches wgpu's types through `slint::wgpu_30::wgpu`, which is the wgpu 30 that `slango` uses (Section 3.2), so it needs no direct dependency on wgpu. `slint` is in `[workspace.dependencies]` with its default features off, and each member adds the features it needs (DEP-2).

SLS-2. An agent that admits a newer minor version of Slint MUST run every test of `slang-slint` and of example 4. It MUST also check ARCH-19 for the wgpu version of `slango`.

The unstable API and the wgpu versions that Slint supports can change in that release.

The public API of the crate names Slint's types `WGPUConfiguration`, `GraphicsAPI`, and `Image`, so `slint` is a public dependency (DEP-3 of the coding standard). Cargo holds one 1.x version of a crate at most, so it selects one Slint for the program and for `slang-slint`. The section "The version of Slint" of the crate-level documentation states three things:

- The versions of Slint that SLS-1 admits.
- That a program depends on `slint` with a requirement that allows one of them, such as `slint = "1"`. With a requirement that excludes them, such as `slint = "~1.17"`, Cargo stops with "failed to select a version for `slint`".
- That the wgpu items come from `unstable-wgpu-30`, outside Slint's promise of compatibility.

The section `Installation` of the crate README states the requirement of the program in one sentence. ARCH-41 of the architecture design states which items of the crate the promise of Semantic Versioning covers.

The crate MUST re-export `slango`, whose types `Device`, `RenderPipeline`, `Draw`, and `Texture` its API names, so that a program reaches the matching version as `slang_slint::slango`. It does not re-export `slint`, because the code that `slint::slint!` generates needs a dependency of the program's own on `slint`.

SLS-3. `slang-slint` SHOULD NOT enable a windowing backend or a renderer of Slint. Cargo features are additive, so an application could not remove a backend or renderer that the library enables.

The features of SLS-1 are the smallest set with which the crate compiles, and they enable neither (Section 3.2).

The application chooses the windowing backend and a renderer on wgpu, as example 4 does (Section 10). A renderer on OpenGL fails at `run()` (Section 3.2).

SLS-4. `slang-slint` MUST contain no unsafe code and MUST emit no logs. The device, the queue, and the texture pass between Slint and `slango` as safe wgpu 30 values (Sections 3.2 and 3.4), and every failure is returned as an error (Section 7), so neither is needed.

This answers Q-19 and Q-16 of the architecture design for `slang-slint`.

The crate inherits the workspace lints. Its manifest has no `[package.metadata.docs.rs]` table, because docs.rs is not supported (Section 4.5 of `docs/design/architecture.md`).

SLS-17. `slang-slint` MUST have exactly one Cargo feature, `vendored = ["slango/vendored"]`, off by default, and MUST NOT read it in its own code. A Slint program that depends on `slang-slint` then links a statically built Slang by enabling the feature on the crate that it depends on (Section 19.1 of the architecture design, SLO-27 of `docs/design/slango.md`). `check-vendored` runs Clippy on `slang-slint` with only this feature and without a Vulkan SDK, which fails when a forward between `slang-slint` and `slang-compiler` is broken (TOOL-7 of `docs/design/tooling.md`).

### 4.2. Licences

`slang-slint` takes Slint's crates, whose licence expression Section 3.6 gives, under `GPL-3.0-only`. The source of `slang-slint` stays under `GPL-3.0-or-later`, which its manifest sets in its own `license` field instead of inheriting the licence of the workspace (ARCH-36 of the architecture design, TOOL-4 of `docs/design/tooling.md`). A program that combines it with Slint under this option is distributed under version 3 of the GNU General Public License only.

The example `shader-playground` links Slint under the same option, so the program built from it is under version 3 of the GNU General Public License only, whatever the licence of the source of the examples package. The library crates under permissive licences depend on neither `slang-slint` nor Slint, so the consequence does not reach them. TOOL-34 of `docs/design/tooling.md` requires that they never do, and a reviewer checks it, because cargo-deny accepts `GPL-3.0-only` for every crate.

SLS-5. The section `Licence` of `crates/slang-slint/README.md` MUST state this consequence, and the crate-level documentation of `slang-slint` and the section `Licence` of the root `README.md` MUST point to it, because a user who distributes a program built with the crate must know the licence of the result first. The crate README is the home of the consequence, so that the fact is stated once (Table 1 of `docs/writing-readmes.md`).

`deny.toml` accepts `GPL-3.0-or-later` for `slang-slint` alone, through an exception. It admits `GPL-3.0-only`, which the Slint crates of `slang-slint` and the examples package need, with the evidence of compatibility with `GPL-3.0-or-later` that TOOL-24 requires, and skips each duplicate version that the library brings under TOOL-26.

It admits `BSD-2-Clause`, `BSD-3-Clause`, and `BSL-1.0` only for the backend and the renderer of the examples package (Section 3.6). Section 8 of `docs/design/tooling.md` records each entry, the evidence, and the owner's exceptions for seven advisories.

## 5. The Device

### 5.1. Configuration for Slint

Slint creates the device, and the application tells Slint what `slango` needs. A device that Slint creates with its defaults has no immediates and no storage buffers, so no `slango` kernel with a buffer runs on it (Section 3.3).

SLS-6. `slang-slint` MUST provide a function `wgpu_configuration` that returns `WGPUConfiguration::Automatic` with `Features::IMMEDIATES`, a `max_immediate_size` of 128 bytes, and `Limits::default()` for every other limit. The application passes it to `BackendSelector::require_wgpu_30` before Slint chooses an adapter, so the device that Slint creates suits `slango` (Section 3.3).

The function cannot ask the adapter for its maximum immediate size, as `slango`'s `Device::new` does (SLO-18), because Slint chooses the adapter after it receives the configuration. Every adapter tested offers at least 128 bytes (Section 3.8 of `docs/design/slango.md`). Every other field of `WGPUSettings` keeps Slint's default.

The other limits stay at the defaults of wgpu, with 8 storage buffers for each shader stage and 128 MiB for one binding, although `Device::new` takes those limits from the adapter. An adapter that does not offer a higher limit would refuse the device. A program that needs more passes a `WGPUConfiguration` of its own, and the documentation of `wgpu_configuration` lists what fails at the default limits.

On an adapter without immediates, Slint's device request fails (SLSA-3), and the application then passes a configuration of its own.

An application can also create the wgpu device itself, pass it to Slint with `WGPUConfiguration::Manual`, and wrap it with `slango::wgpu_30::from_device_and_queue`, which needs nothing from `slang-slint`. This design recommends `wgpu_configuration`, because the application then needs no device code. Section 3.3 records one observation of the other path.

### 5.2. The Device From Slint

SLS-7. `slang-slint` MUST provide a function `device` that takes a `&slint::GraphicsAPI` and returns a `slango::Device` of the device and the queue of its variant `WGPU30`. It MUST return `ErrorKind::UnsupportedGraphicsApi` for every other variant, because only wgpu 30 objects can be shared with `slango`.

The application calls it in `RenderingSetup`. It clones the device and the queue, which wgpu counts by reference (Section 3.2 of `docs/design/slango.md`). The device has no search paths, because `device` takes no options, and the documentation of `device` states this.

SLS-8. `slang-slint` MUST NOT install a rendering notifier, because a window has one notifier (Section 3.3), so a notifier that the library installed would take it from the application.

### 5.3. Driving Frames

This section is non-normative. It is guidance for applications and defines no API.

Slint renders only on request (Section 3.5). An application draws in `BeforeRendering` and calls `Window::request_redraw` in `AfterRendering`, or draws and requests a redraw from a repeated `slint::Timer` on the UI thread. An application that draws only on a change, such as of a slider, requests a redraw only then.

Before each draw, the application reads the element's size in physical pixels from properties of the element, as Section 3.4 describes, and calls `View::resize` (Section 6.2). The `Image` element fills a parent that the layout sizes, so that the texture size does not feed back into the layout.

## 6. The View

### 6.1. The Type

`View` is the one public type of the crate besides its error types. It owns a `slango::Device`, a `slango::RenderPipeline`, and a `slango::Texture`, and holds nothing of Slint.

SLS-9. `View::new` MUST take a `slango::Device`, a `slango::RenderPipeline`, and a size `[u32; 2]` in physical pixels, and create a texture of `TextureFormat::Rgba8Unorm` of that size. Slint imports that format and shows it byte for byte as a CPU image (Section 3.4), so the colours that a shader writes appear unchanged.

`View::new` takes both values by value, because it stores them (OWN-1). It MUST return `ErrorKind::InvalidPipeline` for a pipeline of another device or with a colour format other than `Rgba8Unorm`, because every draw of such a view would fail. `RenderPipeline::device` and `RenderPipeline::colour_format` of `slango` give what the check compares.

A width or a height of zero gives `ErrorKind::InvalidSize` before anything is created. A size over the device's limit reaches `slango::Texture::zeroed`, whose error the view returns as `ErrorKind::Slango` (Section 7).

`View::size` returns the size, and `View::texture` returns the texture, such as for a read back.

SLS-10. `View::draw` MUST return the `slango::Draw` of the view's pipeline with the view's texture set as its colour target, and MUST set nothing else. The application then sets values, buffers, textures, samplers, vertex buffers, and a clear colour by name as with `RenderPipeline::draw`, so the view imposes no scene.

SLS-18. `View::set_pipeline` MUST replace the pipeline of the view and keep its texture, so that a program can reload a shader while the image that Slint holds stays valid. It MUST make the checks of the pipeline that `View::new` makes, and MUST keep the current pipeline when it returns an error.

The view offers no depth target. An application with a pipeline that has a depth format passes a `Depth32Float` texture of the view's size to `Draw::depth`, and replaces it whenever `View::resize` returns `true`. This works with no code of the view.

SLS-11. `View::to_image` MUST return a `slint::Image` that shares the view's current texture, from a clone of the wgpu texture that `slango::wgpu_30::texture` returns, because an image of a copy would not show later draws (Section 3.4).

A `TextureImportError` gives `ErrorKind::TextureImport` with Slint's error as the source. Slint accepts every texture of a view (Section 3.4), so this error is a defect of the crate, and its documentation says so.

The application sets the image on its `Image` element after `View::new` and after each resize that returns `true`. Every later draw into the same texture shows on the next frame that Slint renders.

### 6.2. Resize

SLS-12. `View::resize` MUST create a new texture and return `true` only when the given size differs from the current size. It MUST keep the current texture when it returns an error, because the image that Slint holds shows that texture until the application sets a new one (Section 3.4).

An equal size returns `false` and creates nothing. A width or a height of zero gives `ErrorKind::InvalidSize`, so an application skips resizing and drawing while its element has no area.

### 6.3. Usage Illustration

This illustration shows the form of the API and has not been compiled. It unwraps every error for brevity, and a line marked `// ...` is elided. The program passes the configuration to Slint, creates the view in `RenderingSetup`, and resizes and draws it before each frame with one value set by name:

```rust
use std::{cell::RefCell, rc::Rc};

use slang_slint::View;
use slang_slint::slango::{RenderPipeline, RenderPipelineOptions};
use slint::{ComponentHandle, RenderingState};

slint::slint! {
    export component App inherits Window {
        in property <image> view;
        in-out property <float> tint: 1.0;
        out property <length> view-width: area.width;
        out property <length> view-height: area.height;
        area := Rectangle { Image { source: view; width: parent.width; height: parent.height; } }
    }
}

fn physical_size(app: &App) -> [u32; 2] {
    // ... view-width and view-height times the scale factor, rounded
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    slint::BackendSelector::new()
        .require_wgpu_30(slang_slint::wgpu_configuration())
        .select()?;
    let app = App::new()?;
    let weak = app.as_weak();
    let view: Rc<RefCell<Option<View>>> = Rc::default();
    app.window().set_rendering_notifier(move |state, api| {
        let Some(app) = weak.upgrade() else { return };
        match state {
            RenderingState::RenderingSetup => {
                let device = slang_slint::device(api).unwrap();
                let module = device.load_module("gradient.slang").unwrap();
                let options = RenderPipelineOptions::default();
                let pipeline =
                    RenderPipeline::new(&module, "vsMain", "fsMain", &options).unwrap();
                let new = View::new(device, pipeline, physical_size(&app)).unwrap();
                app.set_view(new.to_image().unwrap());
                *view.borrow_mut() = Some(new);
            }
            RenderingState::BeforeRendering => {
                if let Some(view) = view.borrow_mut().as_mut() {
                    if view.resize(physical_size(&app)).unwrap() {
                        app.set_view(view.to_image().unwrap());
                    }
                    view.draw().set("tint", app.get_tint()).submit(3).unwrap();
                }
            }
            RenderingState::AfterRendering => app.window().request_redraw(),
            _ => {}
        }
    })?;
    app.run()?;
    Ok(())
}
```

## 7. Errors

SLS-13. `slang-slint` MUST have one public error type `Error` and the alias `Result`, as ERR-1 defines, in the form of `slango`'s, with these kinds of `ErrorKind`, because callers match on the kind:

| Kind | Meaning |
| --- | --- |
| `UnsupportedGraphicsApi` | The `GraphicsAPI` that `device` received is not wgpu 30, such as when the application chose a renderer on OpenGL |
| `TextureImport` | Slint rejected the texture of `View::to_image`, and the source error is Slint's `TextureImportError` (SLS-11) |
| `InvalidPipeline` | A pipeline given to `View::new` or `View::set_pipeline` belongs to another device than the view or has another colour format than its texture (SLS-9, SLS-18) |
| `InvalidSize` | A size given to `View::new` or `View::resize` has a width or a height of zero |
| `Slango` | `slango` failed, such as when it created a texture. The source error is the error of `slango` |

The error of a dependency is returned only through `source()`, never as a public type of a field or a variant (ERR-2). The `Display` text names the failed operation and does not repeat the source's text (ERR-4). An error of a draw comes from `slango` directly, because `View::draw` returns `slango`'s builder.

`Error` has no method for the diagnostics of Slang, which `slango::Error` has, because this crate compiles no shader. Its only error of `slango` comes from the creation of a texture and holds no diagnostics.

## 8. Threading

SLS-14. `View` MUST be neither `Send` nor `Sync`, and `Error` and `ErrorKind` MUST be `Send` and `Sync`, each asserted in a test or a `compile_fail` case (CONC-1), and the crate MUST implement neither trait by hand and add no marker. The view holds `slango` types, which are neither (SLO-17 of `docs/design/slango.md`), so the compiler derives the absence of both, and the errors hold only the error of `slango`, which stays both.

The application already keeps the view on the UI thread, where it draws (Section 5.3), so the absence of both traits limits no use that Section 5.3 recommends. The `slint::Image` that `View::to_image` returns is neither `Send` nor `Sync` (Section 3.5), so the application creates and sets it on the UI thread. `slang-slint` starts no thread (CONC-4).

## 9. Tests

`slang-slint` has one integration-test binary, `tests/slang_slint/` (TEST-10). These tests are pure:

- The module `configuration` checks the fields of the configuration of SLS-6.
- The module `device` checks the error path of `device`.
- Two `compile_fail` doctests on `View` in `src/view.rs` assert SLS-14 for `View`, one for `Send` and one for `Sync`. The integration-test binary has no module `view`.
- The unit tests in `src/error.rs` check the `Display` text of each error kind, `source`, and the assertions of SLS-14 for `Error` and `ErrorKind`. They sit in the crate, because only the crate can construct an error of each kind, as in `slango`.

The tests of the module `gpu`, with their helpers in the module `common`, create the device with `slango::Device::new`, so they need no Slint window, no event loop, and no `SLINT_WGPU_CPU`. Their shader draws one triangle that covers the texture, with no vertex buffer. They check:

- The size and the format of a new view (SLS-9).
- A draw that fills the view's texture, read back through `slango` (SLS-10).
- A resize that draws into a new texture of the new size, and a resize to the current size that keeps the texture and its pixels (SLS-12).
- `InvalidSize` for a zero size, for `View::new` and `View::resize`, with the texture and its pixels kept on the error (TEST-6).
- `Slango` with `slango`'s `InvalidArgument` as the source for a size over the device's limit, for `View::new` and `View::resize`, with the texture and its pixels kept on the error.
- `InvalidPipeline` for a pipeline of another device and for one of another colour format, for `View::new` and `View::set_pipeline`, with the pipeline of the view kept on the error (SLS-18).
- A new pipeline that draws into the texture that the image of the view shows (SLS-18).
- An image of `View::to_image` that has the view's size and shares its texture, before and after a resize (SLS-11).

SLS-15. A test of `slang-slint` or of example 4 MUST NOT open a window or need a display, because the Linux CI runner has none, so such a test fails in CI (ARCH-21).

The error path of `device` is tested with `GraphicsAPI::NativeOpenGL` and `GraphicsAPI::WebGL`, which are not non-exhaustive variants, so a test can build them. Its success path has no automated test, because only Slint creates a value of the non-exhaustive variant `GraphicsAPI::WGPU30` (Section 3.3). A struct expression for it outside Slint fails to compile with E0639, and example 4 calls `device` whenever it runs.

These tests answer Q-24 of the architecture design for `slang-slint`: the view is checked headless. The window of example 4, like that of example 3, is not checked headless.

## 10. The Slint Example

Example 4 of the architecture design is the binary target `shader-playground` of the package `slang-rust-examples`, in the directory `examples/src/bin/shader-playground/`. Its files are:

- `main.rs`, which holds the arguments, the backend selection, the rendering notifier, and the watchdog of an unattended run.
- `ui.rs`, which declares the Slint window with `slint::slint!`, so the examples package needs no build script.
- `scene.rs`, which holds the view, the reload, and the draw, and which the examples' test binary also compiles (TEST-1).
- The shared modules `frames.rs`, `report.rs`, and `watched.rs` of `examples/src/shared/`, which it includes with a `#[path]` attribute.

Its shader is `examples/shaders/playground.slang`, which draws a full-screen triangle and colours it from the global uniforms `time`, `brightness`, and `scale`. The vertex entry point `vsMain(float2 corner : POSITION)` takes the three corners (0, 0), (2, 0), and (0, 2) from a vertex buffer that the scene creates, because no shader that reads the vertex index runs on both backends of `slango` on Direct3D 12 (Section 6.5 of `docs/design/slango.md`). The parameters are global uniforms, because `slango` rejects `uniform` parameters of a render entry point (SLO-23).

The window has an `Image` element that fills a `Rectangle` that the layout sizes, and two sliders, "Brightness" from 0 to 1 and "Scale" from 0 to 4, both at 1 by default. In each draw, the example sets `brightness` and `scale` by name from the sliders, and `time` to the seconds since it started.

The example selects the backend with `slang_slint::wgpu_configuration`. In `RenderingSetup`, it gets the device with `slang_slint::device`, prints the adapter's name on standard error, and creates the view. It drives frames from the notifier as Section 5.3 describes.

It computes the element's size in physical pixels with at least one pixel on each side, so a view always exists and `InvalidSize` does not arise. This replaces skipping draws while the element has no area (Section 6.2).

The examples package enables the Slint features of SLS-1 together with `backend-winit` and `renderer-femtovg-wgpu`. The `slint!` of `ui.rs` names the edition 1.19, because Slint 1.19 warns without one and the checks deny warnings, so the example needs Slint 1.19 (Section 3.2). The examples in the documentation of the crate leave the edition out, so that they compile with both versions of SLS-1.

The example reloads its shader as example 3 does (Section 13.5 of `docs/design/slango.md`). Before each frame, it compares the modification time of the file with that of the last load. When the time changed, it loads the module, creates the pipeline, passes it to `View::set_pipeline`, and prints `reloaded the shader` on standard error. The view keeps its texture, so the example sets no new image on the element, which shows the next draw.

When the load fails, the example prints the error and its causes on standard error and keeps drawing with the old pipeline. It does not load the file again until its time changes once more.

SLS-16. Example 4 SHOULD take the option `--frames N`, which closes the window after `N` drawn frames and exits. It SHOULD then fail when it draws no frame for 10 seconds, because otherwise a run needs a person or can wait forever.

With `--frames N`, the example prints `drew N frames` on standard output when it closes the window. A repeated `slint::Timer` of one second checks the bound of 10 seconds, and a frame count of zero is an argument error.

The `gpu` tests in the module `gpu::shader_playground` of the examples' test binary draw the scene offscreen into a small view on a device that `slango` creates, with the example's own shader. They read the pixels back through `View::texture` and check:

- Every pixel against the shader's formula, for two values of each slider and for a later time.
- That a failed reload keeps the wgpu texture of the view and its pixels, and is not tried again until the file changes.
- That a successful reload after a resize draws the new shader's pixels into the same wgpu texture, which keeps the resized size.

These `gpu` tests run on the build's backend of the examples package, through the helper of SLO-43 of `docs/design/slango.md`, so `test-rhi` runs the scene on the backend `rhi` on lavapipe and on WARP (TOOL-53 of `docs/design/tooling.md`).

This crate cannot be built with the backend `rhi`. In that build, the scene holds its own render pipeline and a `slango::Texture` of `Rgba8Unorm` instead of a `View`, replaces the texture on a resize to another size and the pipeline alone on a reload, and the tests check the pixels and the reloads through that texture, through the helper `scene_texture`, and compare no wgpu texture (Section 13.7 of `docs/design/slango.md`). In the build with `wgpu`, the scene holds a `View`. The window of the example stays on wgpu, through `wgpu_configuration` and `device`.

The tests in the module `ffi::shader_playground` start the binary to check `--help` and the argument errors, which need no window.

The example runs locally only (ARCH-21). A user runs it from the workspace root with the Slang library on the library path and a display. On a software adapter such as lavapipe, a run needs `SLINT_WGPU_CPU=1` (Section 3.3):

```sh
SLINT_WGPU_CPU=1 cargo run -p slang-rust-examples --bin shader-playground -- examples/shaders/playground.slang
```

## 11. Assumptions to Confirm

Each row is a statement that this design relies on and that is not yet established. A section that relies on one cites its identifier.

The change that confirms or corrects it states the result in Section 3 and in the section that relies on it, and removes the row. An identifier is never reused.

| Identifier | Assumption | What depends on it | Where it is confirmed |
| --- | --- | --- | --- |
| SLSA-3 | With the configuration of SLS-6, Slint's device request fails on an adapter without immediates or with a smaller immediate size | Section 5.1 | Deferred until such an adapter is used. Every adapter tested offers 128 bytes or more |

Section 3.3 confirms A-14 of the architecture design in part: external GPU content enters Slint through its rendering notifier and its import of wgpu textures, and Slint names the features of that API unstable. Whether Slint has a public Vulkan hook, and whether the API changes in a minor release, is not established. SLS-1 depends on neither.

## 12. Open Questions

This document leaves no question open. The identifiers SLSQ-1 to SLSQ-3 belong to answered questions, so a new question starts at SLSQ-4, because an identifier is never reused.

## 13. Security Considerations

The threat model treats the shader source, the file paths, and the sizes that a program passes as trusted input from the program itself, as Hard Rule 14 of `AGENTS.md` states. `slang-slint` has no unsafe code (SLS-4) and no build script. Its memory safety rests on the safe APIs of Slint, wgpu, and `slango`, and the safety of the GPU's accesses rests on `slango` (Section 16 of `docs/design/slango.md`).

Slint adds many crates to the build graph (Section 3.6) and links fontconfig and the libraries that it uses. `Cargo.lock` fixes their versions, and `cargo-deny` checks their advisories, licences, and sources (Section 4.2).

By the owner's decisions, it ignores seven advisories. Six are for unmaintained crates with no reported vulnerability. Two of these are for `pin-utils` and `chrono`, which the library brings, and four come only with the Slint backend of the unpublished examples package (Section 3.6).

The seventh is for a vulnerability, the denial of service in `zbus` that Section 8 of `docs/design/tooling.md` describes. It also comes only with that backend. `slang-slint` does not bring `zbus`, but a program that enables the winit backend of Slint on Linux does, and is then affected as well.

These attacks are out of scope, because a program that runs them has chosen to: a malicious shader, and a shader or a file that reaches a defect of Slang, naga, wgpu, Slint, or a driver (Section 1.6).

The residual risk is a defect in Slint, in its native libraries, which read the system's font files, or in wgpu or a driver, that corrupts memory in the application's process.

## 14. Operational Considerations

### 14.1. Cargo Features and Environment Variables

`slang-slint` has one Cargo feature, `vendored`, which it forwards to `slango` (SLS-17), and reads no environment variable. Slint reads `SLINT_WGPU_CPU`. When it is unset, Slint's selection with `Automatic` fails on a machine whose only adapter runs on the CPU, such as lavapipe (Section 3.3).

The tests of Section 9 do not need `SLINT_WGPU_CPU`. Building needs what building `slango` needs on the route that the feature selects (Section 17.1 of `docs/design/slango.md`), and on Linux the development files of fontconfig (Section 3.2).

### 14.2. Platforms and Minimum Supported Rust Version

The facts of Section 3 hold on x86_64 Linux with Vulkan (Section 3.1). CI builds the crate on Linux, Windows, and macOS. Example 4 is checked with a window only on x86_64 Linux under Wayland, and not on Windows, macOS, or X11.

The `rust-version` of Slint (Section 3.2) is below the workspace's minimum supported Rust version (MSRV) of 1.99.

### 14.3. Failure Modes

| Failure | Reported as | Recovery |
| --- | --- | --- |
| The application chose no renderer on wgpu | `run()` of Slint fails with the text of Section 3.2, or `device` returns `UnsupportedGraphicsApi` | Enable a renderer on wgpu, such as `renderer-femtovg-wgpu` |
| Only a CPU adapter exists and `SLINT_WGPU_CPU` is unset | Slint's `select()` fails with an error that names the variable | Set `SLINT_WGPU_CPU=1` |
| A kernel does not run on a device that Slint created with its defaults | `slango`'s `Unsupported` from the load, or `InvalidArgument` from `Module::kernel` (Section 3.3) | Pass `wgpu_configuration()` to the backend selector |
| A size has a width or a height of zero | `InvalidSize` | Skip resizing and drawing until the element has an area |
| A texture larger than the device allows | `Slango`, with `slango`'s `InvalidArgument` as the source | Use a smaller element or another adapter |
| The pipeline's colour format is not `Rgba8Unorm`, or the pipeline belongs to another device | `InvalidPipeline` | Create the pipeline on the view's device with the default options |
| The program's requirement on `slint` excludes the versions of SLS-1 | Cargo stops with "failed to select a version for `slint`" | Allow one of these versions, as `slint = "1"` does |
| Slint rejects the texture (SLS-11) | `TextureImport`, with Slint's error as the source | Report it as a defect of `slang-slint` |
| A build on Linux without the development files of fontconfig | The build script of `yeslogic-fontconfig-sys` fails | Install them, such as `libfontconfig-dev` |

### 14.4. Logs

`slang-slint` emits no logs (SLS-4). Slint itself prints the line of Section 3.5 without a D-Bus session, and wgpu's validation layer prints the message of Section 3.2 in a debug build.

### 14.5. Costs

Slint grows the lock file and the build graph (Section 3.6), so a clean build of a crate that uses `slang-slint` takes longer than one of `slango` alone. The windowing backend and the renderer that an application enables add more.

## 15. References

### 15.1. Normative References

- [RFC2119] Bradner, S., "Key words for use in RFCs to Indicate Requirement Levels", BCP 14, RFC 2119, March 1997, <https://www.rfc-editor.org/info/rfc2119>.
- [RFC8174] Leiba, B., "Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words", BCP 14, RFC 8174, May 2017, <https://www.rfc-editor.org/info/rfc8174>.

## Appendix A. Requirement Summary

This table lists every labelled requirement of this document with a one-line summary.

| Label | Section | Summary |
| --- | --- | --- |
| SLS-1 | 4.1 | Depend on `slango` with the feature `unstable-wgpu-30` named, and on `slint` `>=1.18, <1.20` with `compat-1-18`, `std`, and `unstable-wgpu-30` and default features off, and on nothing else. |
| SLS-2 | 4.1 | A new minor version of Slint is admitted only after all tests run again and ARCH-19 is checked. |
| SLS-3 | 4.1 | The library enables no windowing backend or renderer of Slint. |
| SLS-4 | 4.1 | No unsafe code and no logs. |
| SLS-5 | 4.2 | The section `Licence` of the crate README states that a program with Slint is under GPL-3.0-only, and the crate documentation and the root README point to it. |
| SLS-6 | 5.1 | `wgpu_configuration` returns `Automatic` with immediates of 128 bytes and wgpu's default limits. |
| SLS-7 | 5.2 | `device` wraps the wgpu 30 device and queue of a `GraphicsAPI`, and rejects every other variant. |
| SLS-8 | 5.2 | The library installs no rendering notifier. |
| SLS-9 | 6.1 | `View::new` takes a device, a pipeline, and a size, refuses a pipeline of another device or colour format, and creates an `Rgba8Unorm` texture. |
| SLS-10 | 6.1 | `View::draw` returns `slango`'s draw with the view's texture as its colour target and nothing else set. |
| SLS-11 | 6.1 | `View::to_image` returns a `slint::Image` that shares the current texture, and `TextureImport` when Slint rejects it. |
| SLS-12 | 6.2 | `View::resize` replaces the texture only on a new size, reports it, and keeps the texture on an error. |
| SLS-13 | 7 | One `Error` type with the five kinds of Section 7. |
| SLS-14 | 8 | `View` is neither `Send` nor `Sync`, `Error` and `ErrorKind` are both, without a manual implementation, each asserted. |
| SLS-15 | 9 | No test opens a window or needs a display. |
| SLS-16 | 10 | Example 4 offers `--frames N` and fails after 10 seconds without a frame. |
| SLS-17 | 4.1 | One Cargo feature, `vendored`, off by default, which only forwards to `slango`. |
| SLS-18 | 6.1 | `View::set_pipeline` replaces the pipeline under the checks of `View::new`, keeps the texture, and keeps the old pipeline on an error. |
