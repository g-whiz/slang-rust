use super::device::Device;
use super::kernel::Kernel;
use crate::encoding;
use crate::error::{ErrorKind, Result};
use crate::layout::{self, Compiled, CompiledKernel, Rejection, Source};
use crate::module::{Loaded, RejectedKernel};

/// A module that generated code embeds for the backend wgpu: its layout
/// snapshot with the SPIR-V of each entry point, encoded when the code was
/// generated.
#[expect(
    clippy::exhaustive_structs,
    reason = "the hidden module has no stability promise, and generated code builds it with a literal"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Embedded<'a> {
    /// The encoded layout snapshot of the module.
    pub encoded: &'a [u8],
}

/// The objects that the backend wgpu keeps for a [`crate::Module`], which
/// are none, because its kernels hold everything that they run with.
#[derive(Clone)]
pub(crate) struct Module;

impl Module {
    /// Compiles the module of `source` to SPIR-V and creates every kernel of
    /// it on the device.
    pub(crate) fn load(device: &Device, source: &Source<'_>) -> Result<Loaded> {
        Self::load_compiled(device, layout::compile(source)?.compiled)
    }

    /// Decodes the encoded snapshot of an embedded module and creates every
    /// kernel of it on the device, with no call into Slang.
    pub(crate) fn load_embedded(device: &Device, embedded: &Embedded<'_>) -> Result<Loaded> {
        Self::load_compiled(device, encoding::decode(embedded.encoded)?)
    }

    /// Creates every kernel of the snapshot of a compilation on the device,
    /// with no call into Slang, except each kernel that uses an acceleration
    /// structure, which wgpu runs only behind an experimental feature, and
    /// which the module keeps as a rejection.
    fn load_compiled(device: &Device, compiled: Compiled) -> Result<Loaded> {
        let mut kernels = Vec::new();
        let mut rejected = Vec::new();
        for CompiledKernel { layout, spirv } in compiled.kernels {
            if let Some(path) = layout::used_acceleration_structure(&layout.bindings) {
                let detail = format!(
                    "the kernel `{}` uses the acceleration structure `{path}`, and ray tracing needs the feature `rhi` of slango",
                    layout.name
                );
                rejected.push(RejectedKernel {
                    name: layout.name,
                    rejection: Rejection {
                        kind: ErrorKind::Unsupported,
                        detail,
                        source: None,
                    },
                });
                continue;
            }
            let kernel = Kernel::create(device, &layout, spirv)?;
            kernels.push((layout, kernel));
        }
        Ok(Loaded {
            module: Self,
            kernels,
            rejected,
            render: compiled.render,
            ray_tracing: Vec::new(),
        })
    }
}
