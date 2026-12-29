# slang-rhi

The crate slang-rhi provides safe Rust wrappers over the C++ library [slang-rhi](https://github.com/shader-slang/slang-rhi), the render hardware interface of the [Slang](https://shader-slang.org) shader compiler, to run compute kernels, draw with render pipelines, and trace rays on the graphics processing unit (GPU) with Vulkan on Linux and Direct3D 12 on Windows, and, with its opt-in features, to run compute kernels through CUDA, where OptiX adds ray tracing, and on the central processing unit (CPU).

It builds on the raw bindings of [slang-rhi-sys](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-rhi-sys/README.md) and compiles through [slang-compiler](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-compiler/README.md). Most programs use [slango](https://github.com/g-whiz/slang-rust/blob/main/crates/slango/README.md) instead, which runs kernels and render pipelines behind one API that sets parameters by name, through wgpu by default and through this crate with its feature `rhi`, with which it also traces rays.

> [!NOTE]
> This crate follows Semantic Versioning for its documented public API. The [project status](https://github.com/g-whiz/slang-rust#status) says what the promise leaves out.

## Installation

```toml
[dependencies]
slang-rhi = "1.1"
```

A device takes a global session of slang-compiler, which this crate re-exports as `slang_rhi::slang_compiler`, so a program needs no dependency of its own on it.

## Example

This program opens a device with the graphics API of the platform and prints the API and the name of its adapter. It needs a Vulkan driver on Linux or a Direct3D 12 adapter on Windows when it runs, so its doctest is compiled but not run:

```rust,no_run
use slang_rhi::slang_compiler::GlobalSession;
use slang_rhi::{Device, DeviceDesc};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let desc = DeviceDesc::new(GlobalSession::new()?);
    let device = Device::new(&desc)?;
    let info = device.info();
    println!("{} on {}", info.api_name(), info.adapter_name());
    Ok(())
}
```

The [crate documentation](https://g-whiz.github.io/slang-rust/slang_rhi/) shows a whole compute dispatch: it compiles a kernel, binds a buffer and a value by name, runs the kernel, and reads the result back.

## Requirements

The crate always builds Slang and slang-rhi from source and never uses the Slang of a Vulkan SDK, so building it needs the tools that the [slang-src documentation](https://g-whiz.github.io/slang-rust/slang_src/#what-a-vendored-build-needs) lists, and on Windows a Windows SDK, as the [slang-rhi-sys documentation](https://g-whiz.github.io/slang-rust/slang_rhi_sys/) describes.

The crate builds on Linux with the GNU C library and on x86_64 Windows with the Microsoft toolchain, and not on macOS. A program needs a Vulkan driver on Linux, and `dxcompiler.dll` on Windows when it creates a pipeline, as the [crate documentation](https://g-whiz.github.io/slang-rust/slang_rhi/) describes together with what the crate does not cover. A CUDA device needs the NVIDIA driver and the CUDA toolkit, and a CPU device a C++ compiler, when a program runs, as [CUDA and CPU devices](https://g-whiz.github.io/slang-rust/slang_rhi/#cuda-and-cpu-devices) describes. A program built with OptiX contains code under a licence agreement of NVIDIA, whose terms the [slang-rhi-sys documentation](https://g-whiz.github.io/slang-rust/slang_rhi_sys/#the-optix-headers) states.

## Documentation

The [API documentation](https://g-whiz.github.io/slang-rust/slang_rhi/) describes every item, the compute path, the textures, render pipelines, and render passes of a draw, ray tracing, the matrices of cooperative vectors, the addresses of buffers, resource tables, the CUDA and CPU devices, ownership and threads, debug messages, and the limits of the crate. The [project README](https://github.com/g-whiz/slang-rust) lists the other crates.

## Licence

This crate is licensed under either of the [Apache License, Version 2.0](https://github.com/g-whiz/slang-rust/blob/main/LICENSE-APACHE) or the [MIT licence](https://github.com/g-whiz/slang-rust/blob/main/LICENSE-MIT), at your option.
