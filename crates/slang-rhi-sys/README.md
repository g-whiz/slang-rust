# slang-rhi-sys

slang-rhi-sys provides the raw, unsafe Rust bindings to [slang-rhi](https://github.com/shader-slang/slang-rhi), the render hardware interface of the [Slang](https://shader-slang.org) shader compiler. Its build script generates the bindings from the slang-rhi headers in every build, and builds slang-rhi from source and links it statically. Most programs depend on [slang-rhi](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-rhi/README.md) instead, which wraps these bindings in a safe API for compute dispatches, draws, and ray tracing.

> [!NOTE]
> The bindings are not stable and can change in a minor release of this crate. The [project status](https://github.com/g-whiz/slang-rust#status) says what the promise of Semantic Versioning covers.

## Installation

```toml
[dependencies]
slang-rhi-sys = "1.0"
```

A program names an item of the Slang headers in the bindings, such as `ISlangUnknown` or a global session, through `slang_rhi_sys::slang_compiler_sys`, which this crate re-exports, so it needs no dependency of its own on slang-compiler-sys.

## Requirements

The crate always builds Slang and slang-rhi from one Slang source tree, which slang-src clones, and never uses the Slang of a Vulkan SDK. Building it needs the tools that the [slang-src documentation](https://g-whiz.github.io/slang-rust/slang_src/#what-a-vendored-build-needs) lists, and on Windows a Windows SDK, as the [crate documentation](https://g-whiz.github.io/slang-rust/slang_rhi_sys/) describes.

The crate builds on Linux with the GNU C library, with the Vulkan backend of slang-rhi, and on x86_64 Windows with the Microsoft toolchain, with its Direct3D 12 backend. It does not build on macOS. On Windows, a program that creates a pipeline needs `dxcompiler.dll` when it runs, as the [crate documentation](https://g-whiz.github.io/slang-rust/slang_rhi_sys/) describes. On both platforms, the opt-in features of the crate add the CUDA backend of slang-rhi, with OptiX, and its CPU backend. When a program runs, a CUDA device needs the NVIDIA driver and the CUDA toolkit, and a CPU device a C++ compiler, as [the CUDA and CPU devices](https://g-whiz.github.io/slang-rust/slang_rhi_sys/#the-cuda-and-cpu-devices) describes.

A program built with this crate contains code of slang-rhi and Slang, which is under the licence `Apache-2.0 WITH LLVM-exception`, and third-party code under its own licences, which the [crate documentation](https://g-whiz.github.io/slang-rust/slang_rhi_sys/) lists with the notices that a distributor of a binary carries. A program built with OptiX also contains code from the OptiX headers of NVIDIA, under a licence agreement of NVIDIA whose terms [the OptiX headers](https://g-whiz.github.io/slang-rust/slang_rhi_sys/#the-optix-headers) states.

## Documentation

The [API documentation](https://g-whiz.github.io/slang-rust/slang_rhi_sys/) describes the shape of the bindings, the build, the CUDA and CPU backends, and the safety contract that every binding shares. The [project README](https://github.com/g-whiz/slang-rust) lists the other crates.

## Licence

slang-rhi-sys is licensed under `Apache-2.0 WITH LLVM-exception`, the licence of Slang. The text is in [LICENSE-APACHE-LLVM](https://github.com/g-whiz/slang-rust/blob/main/LICENSE-APACHE-LLVM).
