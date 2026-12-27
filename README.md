# slang-rust

[![CI](https://github.com/g-whiz/slang-rust/actions/workflows/ci.yml/badge.svg)](https://github.com/g-whiz/slang-rust/actions/workflows/ci.yml)

slang-rust is a set of Rust crates for the [Slang](https://shader-slang.org) shader language. With them, a Rust program compiles Slang shaders, inspects them, and runs them on the graphics processing unit (GPU).

Most programs start with the crate slango and use it to do these things:

- Run compute kernels and draw with render pipelines.
- Call plain Slang functions over tensors, compute their gradients, and train small neural networks.
- Trace rays, and run compute kernels on CUDA or on the central processing unit (CPU).
- Use bindless resources, with which a shader chooses among many textures, buffers, and samplers while it runs.
- Submit several commands in one batch, let the GPU decide how much work a command does, read results back without blocking, measure GPU time, and name commands for a graphics debugger.

slango uses [wgpu](https://wgpu.rs) by default. With its feature `rhi`, it uses [slang-rhi](https://github.com/shader-slang/slang-rhi), the render hardware interface of Slang, instead. Ray tracing, bindless resources, and batches need `rhi`, and CUDA and the CPU need further features, which turn `rhi` on. Rays can hit triangles and boxes and, on a device that offers them, spheres, linear swept spheres, and triangles with opacity micromaps.

Other crates generate typed Rust bindings to a Slang file, compile shaders without a GPU, and show what a shader draws in a [Slint](https://slint.dev) user interface.

## Status

The crates follow [Semantic Versioning](https://semver.org/) for their documented public API and their Cargo features. A minor release can still change some parts, such as the raw bindings, the items that expose them, undocumented parts of generated code, and features whose name starts with `unstable-`. The section "Stability" in the [documentation of each crate](#crates) lists these parts.

All crates share one version and require each other at exactly that version. If your program names several of them, keep them at the same version and update them together.

## Crates

| Crate | Use it to | API documentation |
| --- | --- | --- |
| [slango](https://github.com/g-whiz/slang-rust/blob/main/crates/slango/README.md) | Run Slang kernels and functions, compute gradients, draw, and trace rays from Rust. | [slango](https://g-whiz.github.io/slang-rust/slango/) |
| [slango-macros](https://github.com/g-whiz/slang-rust/blob/main/crates/slango-macros/README.md) | Generate typed Rust bindings to a Slang file while your crate builds, for use with slango. | [slango_macros](https://g-whiz.github.io/slang-rust/slango_macros/) |
| [slang-compiler](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-compiler/README.md) | Compile Slang shaders and reflect their parameters, with no GPU. | [slang_compiler](https://g-whiz.github.io/slang-rust/slang_compiler/) |
| [slang-slint](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-slint/README.md) | Show what slango draws through wgpu in a Slint user interface. | [slang_slint](https://g-whiz.github.io/slang-rust/slang_slint/) |
| [slang-rhi](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-rhi/README.md) | Call slang-rhi through a safe API where slango does not offer enough control, such as over the fences of a submission. | [slang_rhi](https://g-whiz.github.io/slang-rust/slang_rhi/) |
| [slango-codegen](https://github.com/g-whiz/slang-rust/blob/main/crates/slango-codegen/README.md) | Generate the typed bindings of slango-macros outside a macro call, such as to print them. | [slango_codegen](https://g-whiz.github.io/slang-rust/slango_codegen/) |
| [slang-compiler-sys](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-compiler-sys/README.md) | Call the raw Slang API where slang-compiler has no safe wrapper. | [slang_compiler_sys](https://g-whiz.github.io/slang-rust/slang_compiler_sys/) |
| [slang-rhi-sys](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-rhi-sys/README.md) | Call the raw slang-rhi API where slang-rhi has no safe wrapper. | [slang_rhi_sys](https://g-whiz.github.io/slang-rust/slang_rhi_sys/) |
| [slang-glslang-sys](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-glslang-sys/README.md) | Give a Slang built from source its SPIR-V optimizer when you use slang-compiler-sys directly. | [slang_glslang_sys](https://g-whiz.github.io/slang-rust/slang_glslang_sys/) |
| [slang-src](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-src/README.md) | Provide the Slang source tree to the build scripts of the other crates, which depend on it for you. | [slang_src](https://g-whiz.github.io/slang-rust/slang_src/) |
| [slang-bindgen](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-bindgen/README.md) | Generate raw Rust bindings from the Slang headers with libclang. | [slang_bindgen](https://g-whiz.github.io/slang-rust/slang_bindgen/) |

## Requirements

The crates need Rust 1.99 or later. A minor release can raise this version, and a patch release does not.

The crates support 64-bit targets only. These targets are tested:

- Linux on x86-64, `x86_64-unknown-linux-gnu`.
- Windows on x86-64 with the Microsoft toolchain, `x86_64-pc-windows-msvc`.
- macOS on Apple silicon, `aarch64-apple-darwin`.

On macOS on x86-64, `x86_64-apple-darwin`, the bindings are only type-checked, never linked or run. Every other 64-bit target is untested and unsupported, and the build warns about it.

slang-rhi, slang-rhi-sys, and slango with its feature `rhi` build only on Linux with the GNU C library and on Windows on x86-64 with the Microsoft toolchain, and not on macOS. The [slang-rhi README](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-rhi/README.md) says what they need to build and to run, including on CUDA and the CPU.

Building needs Slang, from an installed Vulkan SDK or built from source with the feature `vendored`, and libclang, as the [slang-compiler-sys documentation](https://g-whiz.github.io/slang-rust/slang_compiler_sys/) describes.

## Getting Started

Run this command in the directory of your Cargo package to add slango:

```sh
cargo add slango
```

The [slango README](https://github.com/g-whiz/slang-rust/blob/main/crates/slango/README.md#example) shows a first program, which runs a compute kernel over four numbers and prints the result.

## Examples

Run each command from the root of a clone of the repository. With the Slang of a Vulkan SDK, each example also needs the Slang shared library on the library path when it starts, as [the Slang of a Vulkan SDK](https://g-whiz.github.io/slang-rust/slang_compiler_sys/#the-slang-of-a-vulkan-sdk) in the slang-compiler-sys documentation describes.

```sh
# Compile a Slang file and print its entry points and parameters.
cargo run -p slang-rust-examples --bin compile-and-reflect -- examples/shaders/scale.slang
# Run a compute kernel with slango, call a plain function and compute its gradients, and check the results.
cargo run -p slang-rust-examples --bin compute-kernel -- examples/shaders/saxpy.slang
# Draw a textured quad in a window, with the default backend of slango only, and reload the shader when its file changes.
cargo run -p slang-rust-examples --bin windowed-renderer -- examples/shaders/textured-quad.slang
# Show a shader in a Slint window with two sliders, with the default backend of slango only, and reload it when its file changes.
cargo run -p slang-rust-examples --bin shader-playground -- examples/shaders/playground.slang
# Run a compute kernel through the typed bindings of slango-macros and check its results.
cargo run -p slang-rust-examples --bin typed-kernel
# Fit a small neural network to a function with the optimizer Adam of slango, and check its loss.
cargo run -p slang-rust-examples --bin fit-function
# Fit the same network with a layer that uses cooperative vectors, on a Vulkan device that trains with them.
cargo run -p slang-rust-examples --no-default-features --features rhi,vendored --bin fit-function -- --mode cooperative
# Render a room by path tracing through the typed bindings of slango-macros with the backend rhi of slango, and write path-tracer.png.
cargo run -p slang-rust-examples --no-default-features --features rhi,vendored --bin path-tracer
```

## Documentation

The [hosted API documentation](https://g-whiz.github.io/slang-rust/) covers every published crate and is built from each release tag. Contributors read [AGENTS.md](https://github.com/g-whiz/slang-rust/blob/main/AGENTS.md), which holds the rules for working in the repository.

## Getting Help

Report a bug or ask a question in the [issues of the repository](https://github.com/g-whiz/slang-rust/issues).

## Licence

Each crate has its own licence, which its README states:

| Crates | Licence |
| --- | --- |
| [slango](https://github.com/g-whiz/slang-rust/blob/main/crates/slango/README.md), [slango-macros](https://github.com/g-whiz/slang-rust/blob/main/crates/slango-macros/README.md), [slango-codegen](https://github.com/g-whiz/slang-rust/blob/main/crates/slango-codegen/README.md), [slang-compiler](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-compiler/README.md), [slang-rhi](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-rhi/README.md), and [slang-bindgen](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-bindgen/README.md) | `MIT OR Apache-2.0` |
| [slang-compiler-sys](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-compiler-sys/README.md), [slang-rhi-sys](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-rhi-sys/README.md), [slang-glslang-sys](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-glslang-sys/README.md), and [slang-src](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-src/README.md) | `Apache-2.0 WITH LLVM-exception`, the licence of Slang |
| [slang-slint](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-slint/README.md) | `GPL-3.0-or-later` |

slang-slint depends on Slint, and the [slang-slint README](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-slint/README.md) states what that means for the licence of a program that uses it.
