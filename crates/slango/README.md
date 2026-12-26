# slango

slango runs [Slang](https://shader-slang.org) compute kernels and render pipelines, and calls plain Slang functions over tensors and computes their gradients, on the graphics processing unit (GPU) from Rust, through [wgpu](https://wgpu.rs) by default or through [slang-rhi](https://github.com/shader-slang/slang-rhi), the render hardware interface of Slang, with its feature `rhi`, with the same API on both. With the feature `rhi`, it also traces rays, through ray tracing pipelines or the ray queries of a kernel, and with the features `cuda` and `cpu`, which build on it, it runs kernels through CUDA on an NVIDIA GPU or on the central processing unit (CPU).

It also [trains small neural networks](https://g-whiz.github.io/slang-rust/slango/#training-a-neural-network) with the optimizer Adam on both backends. With the feature `rhi`, a kernel can use [cooperative vectors](https://g-whiz.github.io/slang-rust/slango/#cooperative-vectors) on a Vulkan device that offers them, and the feature `neural` adds [Slang's module of neural network layers](https://g-whiz.github.io/slang-rust/slango/#slangs-neural-module).

With the backend `rhi`, a program can also submit several commands in one [batch](https://g-whiz.github.io/slang-rust/slango/#batches), let the GPU decide how much work a command does, read results back without blocking, and measure GPU time.

The crate builds on [slang-compiler](https://github.com/g-whiz/slang-rust/blob/main/crates/slang-compiler/README.md), which a program uses instead to compile or reflect shaders without a GPU, and [slango-macros](https://github.com/g-whiz/slang-rust/blob/main/crates/slango-macros/README.md) generates typed bindings to its kernels and ray tracing pipelines while a crate builds.

> [!NOTE]
> This crate follows Semantic Versioning for its documented public API. The [project status](https://github.com/g-whiz/slang-rust#status) says what the promise leaves out.

## Installation

```toml
[dependencies]
slango = "1.0"
```

A library that depends on slango leaves the choice of the backend to the program, so it turns the default features off and forwards them:

```toml
[features]
default = ["wgpu"]
rhi = ["slango/rhi"]
wgpu = ["slango/wgpu"]

[dependencies]
slango = { version = "1.0", default-features = false }
```

[Choosing a backend](https://g-whiz.github.io/slang-rust/slango/#choosing-a-backend) in the API documentation says why.

## Example

This program loads a Slang module from source, runs its kernel `scale` over a buffer of four numbers, and prints the result. It needs a GPU driver or a software driver when it runs, so its doctest is compiled but not run:

```rust,no_run
use slango::{Buffer, Device, DeviceOptions};

const SOURCE: &str = r#"
    RWStructuredBuffer<float> data;
    uniform float factor;
    uniform uint count;

    [shader("compute")]
    [numthreads(64, 1, 1)]
    void scale(uint3 id : SV_DispatchThreadID)
    {
        if (id.x < count) { data[id.x] *= factor; }
    }
"#;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let device = Device::new(&DeviceOptions::default())?;
    let module = device.load_module_from_source("scale", SOURCE)?;
    let data = Buffer::from_slice(&device, &[1.0_f32, 2.0, 3.0, 4.0])?;
    module
        .kernel("scale")?
        .call()
        .set("factor", 2.0_f32)
        .set("count", 4_u32)
        .bind("data", &data)
        .dispatch([4, 1, 1])?;
    let result: Vec<f32> = data.read()?;
    println!("{result:?}");
    Ok(())
}
```

The program prints this line:

```text
[2.0, 4.0, 6.0, 8.0]
```

## Requirements

Building needs Slang, from an installed Vulkan SDK or built from source with the feature `vendored`, and libclang, as the [slang-compiler-sys documentation](https://g-whiz.github.io/slang-rust/slang_compiler_sys/) describes. The [features of this crate](https://g-whiz.github.io/slang-rust/slango/#features) say what its features do.

The feature `rhi` builds Slang and slang-rhi from source, on fewer platforms than the default backend, as [choosing a backend](https://g-whiz.github.io/slang-rust/slango/#choosing-a-backend) in the API documentation describes. With the default backend on Direct3D 12 or Metal, a plain variable that a shader loop computes from something else that the loop changes, such as a sum of `a[j]` over the counter `j`, can get a wrong value without an error. The same section shows a way around it.

Running a kernel or a draw needs a GPU adapter, which a GPU or a software driver provides, as the [platform support](https://g-whiz.github.io/slang-rust/slango/#platform-support) of the API documentation describes. A device on CUDA needs the NVIDIA driver and the CUDA toolkit, and a device on the CPU a C++ compiler, when a program runs, as [`DeviceType`](https://g-whiz.github.io/slang-rust/slango/enum.DeviceType.html) describes.

## Documentation

The [API documentation](https://g-whiz.github.io/slang-rust/slango/) describes every item, including the parameters that a kernel or a render pipeline can take, the differences between the two backends and between the device types, and the changes from each published release. Its section [Functions and gradients](https://g-whiz.github.io/slang-rust/slango/#functions-and-gradients) describes calls of plain functions. The [examples of the repository](https://github.com/g-whiz/slang-rust#examples) include a compute kernel, a windowed renderer, a path tracer, and the training of a small neural network. The [project README](https://github.com/g-whiz/slang-rust) lists the other crates.

## Licence

This crate is licensed under either of the [Apache License, Version 2.0](https://github.com/g-whiz/slang-rust/blob/main/LICENSE-APACHE) or the [MIT licence](https://github.com/g-whiz/slang-rust/blob/main/LICENSE-MIT), at your option.
