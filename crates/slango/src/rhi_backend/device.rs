use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

use slang_compiler::GlobalSession;
use slang_rhi::{
    Adapter, AdapterType, BufferDesc, BufferUsage, CommandEncoder, CommandQueue, DeviceInfo,
};

use super::batch::Timeline;
use super::cooperative::Product;
use super::error::{Call, from_rhi};
use crate::__private::EmbeddedSource;
use crate::device::{AdapterSelection, DeviceOptions, DeviceType, no_adapter_detail};
use crate::error::{Error, ErrorKind, Result};
use crate::function::get_or_try_init;
use crate::texture::TextureLimits;

const FIND_ADAPTER: &str = "find a GPU adapter";
const REQUEST: &str = "request a device";
const LIST_PRODUCTS: &str = "list the cooperative vector products of a device";

/// The graphics API of the devices of the platform.
#[cfg(target_os = "windows")]
const PLATFORM: slang_rhi::DeviceType = slang_rhi::DeviceType::D3d12;
#[cfg(not(target_os = "windows"))]
const PLATFORM: slang_rhi::DeviceType = slang_rhi::DeviceType::Vulkan;

/// Returns the device type of slang-rhi of `device_type`, whose adapters
/// [`AdapterSelection::Software`] and [`AdapterSelection::Name`] search.
fn rhi_device_type(device_type: DeviceType) -> slang_rhi::DeviceType {
    match device_type {
        DeviceType::Platform => PLATFORM,
        #[cfg(feature = "cuda")]
        DeviceType::Cuda => slang_rhi::DeviceType::Cuda,
        #[cfg(feature = "cpu")]
        DeviceType::Cpu => slang_rhi::DeviceType::Cpu,
    }
}

/// The device of slang-rhi of a [`crate::Device`], with its queue and the
/// global session of Slang with which it compiles.
#[derive(Clone)]
pub(crate) struct Device {
    shared: Rc<Shared>,
}

struct Shared {
    device_type: DeviceType,
    queue: CommandQueue,
    device: slang_rhi::Device,
    /// The buffer of zeros that feeds the vertex attributes that a vertex
    /// entry point declares and does not use, whether or not a draw gives a
    /// buffer for them, once a draw has needed it.
    zeros: RefCell<Option<slang_rhi::Buffer>>,
    global_session: GlobalSession,
    /// The module `slang.neural`, which each load of a program's module on
    /// the device compiles first, when the options ask for it.
    neural: Option<EmbeddedSource<'static>>,
    /// The products with cooperative vectors that the device lists, once a
    /// load has compared the products of a kernel with them.
    products: OnceCell<Vec<Product>>,
    /// The fence that the submitted batches signal.
    timeline: Timeline,
}

/// The module `slang.neural` as one text. Slang finds the module of the
/// session named `slang/neural` for `import slang.neural`.
#[cfg(feature = "neural")]
const NEURAL: EmbeddedSource<'static> = EmbeddedSource {
    name: "slang/neural",
    path: "slang/neural.slang",
    text: include_str!(concat!(env!("OUT_DIR"), "/neural.slang")),
};

/// Returns the module `slang.neural` when `enabled`, or fails with
/// [`ErrorKind::Unsupported`] on a device type on which none of its layers
/// runs.
#[cfg(feature = "neural")]
fn neural_source(
    enabled: bool,
    device_type: slang_rhi::DeviceType,
) -> Result<Option<EmbeddedSource<'static>>> {
    if enabled && device_type == slang_rhi::DeviceType::D3d12 {
        return Err(Error::new(ErrorKind::Unsupported, REQUEST).with_detail(
            "the option `neural` needs pointers in shaders, which Slang does not compile for Direct3D 12".to_owned(),
        ));
    }
    Ok(enabled.then_some(NEURAL))
}

/// The size in bytes of the buffer of zeros, one attribute of the largest
/// vertex format, four 32-bit numbers.
const ZEROS_SIZE: u64 = 16;

impl Device {
    pub(crate) fn new(options: &DeviceOptions) -> Result<Self> {
        let device_type = rhi_device_type(options.device_type);
        #[cfg(feature = "neural")]
        let neural = neural_source(options.neural, device_type)?;
        #[cfg(not(feature = "neural"))]
        let neural = None;
        let adapter = select_adapter(&options.adapter, options.device_type)?;
        let global_session = GlobalSession::new().map_err(|error| {
            Error::new(ErrorKind::DeviceRequest, REQUEST)
                .with_messages(&error.to_string(), error.diagnostics().clone())
        })?;
        let desc = slang_rhi::DeviceDesc::new(global_session.clone());
        let desc = match &adapter {
            Some(adapter) => desc.with_adapter(adapter),
            None => desc.with_device_type(device_type),
        };
        let desc = match options.bindless_limits {
            Some(limits) => desc.with_bindless_limits(
                slang_rhi::BindlessLimits::new()
                    .with_buffers(limits.buffers)
                    .with_textures(limits.textures)
                    .with_samplers(limits.samplers)
                    .with_combined_texture_samplers(limits.combined_texture_samplers)
                    .with_acceleration_structures(limits.acceleration_structures),
            ),
            None => desc,
        };
        let desc = desc.with_debug_labels(options.debug_labels);
        #[cfg(feature = "optix")]
        let desc = match &options.optix_include_dir {
            Some(dir) => desc.with_optix_include_dir(dir),
            None => desc,
        };
        let device = slang_rhi::Device::new(&desc)
            .map_err(|error| from_rhi(REQUEST, Call::NewDevice, error))?;
        let queue = device
            .queue()
            .map_err(|error| from_rhi(REQUEST, Call::NewDevice, error))?;
        Ok(Self {
            shared: Rc::new(Shared {
                device_type: options.device_type,
                queue,
                device,
                zeros: RefCell::new(None),
                global_session,
                neural,
                products: OnceCell::new(),
                timeline: Timeline::default(),
            }),
        })
    }

    pub(crate) fn adapter_name(&self) -> &str {
        self.info().adapter_name()
    }

    /// Returns the names of the adapters of the device type `device_type`.
    pub(crate) fn adapter_names(device_type: DeviceType) -> Result<Vec<String>> {
        Ok(names(&adapters(rhi_device_type(device_type))?))
    }

    /// Returns the size in bytes of the largest buffer that the device
    /// allows, which is the size that slang-rhi assumes, or the largest size
    /// when the device reports none, so that no check refuses a size against
    /// it.
    pub(crate) fn max_buffer_size(&self) -> u64 {
        self.info().max_buffer_size().unwrap_or(u64::MAX)
    }

    /// Returns the largest number of texels of each shape along one axis, and
    /// of layers, that the device allows, or the largest number for
    /// each one that the device does not report.
    pub(crate) fn texture_limits(&self) -> TextureLimits {
        let info = self.info();
        TextureLimits {
            dimension_2d: info.max_texture_dimension_2d().unwrap_or(u32::MAX),
            dimension_3d: info.max_texture_dimension_3d().unwrap_or(u32::MAX),
            dimension_cube: info.max_texture_dimension_cube().unwrap_or(u32::MAX),
            layers: info.max_texture_layers().unwrap_or(u32::MAX),
        }
    }

    /// Returns the largest number of storage buffers that the device binds
    /// to one kernel, which slang-rhi does not report.
    #[expect(
        clippy::unused_self,
        reason = "the device of the backend wgpu reads its limits, and both backends offer the same method"
    )]
    pub(crate) fn max_storage_buffers(&self) -> u32 {
        u32::MAX
    }

    /// Returns the size in bytes of the largest storage buffer that the
    /// device binds, which slang-rhi does not report.
    #[expect(
        clippy::unused_self,
        reason = "the device of the backend wgpu reads its limits, and both backends offer the same method"
    )]
    pub(crate) fn max_storage_buffer_size(&self) -> u64 {
        u64::MAX
    }

    /// Returns the size in bytes of the groupshared memory of a kernel that
    /// the device allows, which slang-rhi does not report, or `None` for the
    /// CPU. Slang has no groupshared memory in the code for the CPU, where
    /// the threads of a dispatch run one after another.
    #[cfg_attr(
        not(feature = "cpu"),
        expect(
            clippy::unnecessary_wraps,
            reason = "only the CPU device, which this build leaves out, has no groupshared memory"
        )
    )]
    pub(crate) fn max_groupshared_size(&self) -> Option<u32> {
        match self.device_type() {
            DeviceType::Platform => Some(u32::MAX),
            #[cfg(feature = "cuda")]
            DeviceType::Cuda => Some(u32::MAX),
            #[cfg(feature = "cpu")]
            DeviceType::Cpu => None,
        }
    }

    /// Returns the largest number of thread groups of one dispatch along
    /// each axis that the device allows, or the largest numbers when the
    /// device does not report one along every axis.
    pub(crate) fn max_workgroups(&self) -> [u32; 3] {
        self.info()
            .max_compute_dispatch_thread_groups()
            .unwrap_or([u32::MAX; 3])
    }

    /// Returns whether the device cannot run an entry point that declares a
    /// pointer, whether or not its code uses it, because Slang compiles none
    /// for it.
    pub(crate) fn refuses_declared_pointers(&self) -> bool {
        self.info().device_type() == slang_rhi::DeviceType::D3d12
    }

    /// Fails with [`ErrorKind::Unsupported`] before any call into slang-rhi
    /// when the device type of the device has no render pipelines, which are
    /// what `operation` creates.
    pub(crate) fn check_rendering(&self, operation: &'static str) -> Result<()> {
        refuse(self.shared.device_type, Offer::Rendering, operation)
    }

    /// Fails with [`ErrorKind::Unsupported`] before any call into slang-rhi
    /// when the device type of the device has no textures and samplers, one
    /// of which `operation` creates.
    pub(crate) fn check_textures(&self, operation: &'static str) -> Result<()> {
        refuse(self.shared.device_type, Offer::Textures, operation)
    }

    /// Fails with [`ErrorKind::Unsupported`] before any call into slang-rhi
    /// when the device type of the device has neither the draws nor the
    /// kernels that write mip levels, which `operation` generates.
    pub(crate) fn check_mip_generation(&self, operation: &'static str) -> Result<()> {
        refuse(self.shared.device_type, Offer::MipGeneration, operation)
    }

    /// Fails with [`ErrorKind::Unsupported`] before any call into slang-rhi
    /// when the device type of the device has no indirect dispatches, one of
    /// which `operation` makes.
    pub(super) fn check_indirect_dispatch(&self, operation: &'static str) -> Result<()> {
        refuse(self.shared.device_type, Offer::IndirectDispatch, operation)
    }

    /// Returns the device type with which the device was created.
    pub(super) fn device_type(&self) -> DeviceType {
        self.shared.device_type
    }

    /// Returns the limits of the device that slang-rhi reports.
    pub(super) fn info(&self) -> &DeviceInfo {
        self.shared.device.info()
    }

    /// Returns the buffer of 16 zero bytes of the device, which holds one
    /// attribute of every vertex format and which the device creates when
    /// a draw first needs it.
    pub(super) fn zeros(&self) -> std::result::Result<slang_rhi::Buffer, slang_rhi::Error> {
        if let Some(zeros) = self.shared.zeros.borrow().as_ref() {
            return Ok(zeros.clone());
        }
        let desc = BufferDesc::new(ZEROS_SIZE, BufferUsage::VERTEX_BUFFER);
        let zeros = self.shared.device.create_buffer(&desc, Some(&[0; 16]))?;
        *self.shared.zeros.borrow_mut() = Some(zeros.clone());
        Ok(zeros)
    }

    /// Returns the module `slang.neural` when the options of the device ask
    /// for it.
    pub(super) fn neural(&self) -> Option<&EmbeddedSource<'static>> {
        self.shared.neural.as_ref()
    }

    /// Returns the products of a matrix and a cooperative vector that the
    /// device lists. slang-rhi reads the list at the first call only, so that
    /// a program without cooperative vectors never asks for it.
    pub(super) fn cooperative_products(&self) -> Result<&[Product]> {
        get_or_try_init(&self.shared.products, || {
            let listed = self
                .shared
                .device
                .cooperative_vector_properties()
                .map_err(|error| from_rhi(LIST_PRODUCTS, Call::Other, error))?;
            Ok(listed.into_iter().map(Product::listed).collect())
        })
        .map(Vec::as_slice)
    }

    /// Returns the global session of Slang with which the device compiles.
    pub(super) fn global_session(&self) -> &GlobalSession {
        &self.shared.global_session
    }

    pub(super) fn rhi_device(&self) -> &slang_rhi::Device {
        &self.shared.device
    }

    pub(super) fn timeline(&self) -> &Timeline {
        &self.shared.timeline
    }

    pub(super) fn queue(&self) -> &CommandQueue {
        &self.shared.queue
    }

    /// Records commands with `record` in a command encoder of their own and
    /// submits them for `operation`, which every error of slang-rhi names.
    pub(super) fn submit(
        &self,
        operation: &'static str,
        call: Call,
        record: impl FnOnce(&mut CommandEncoder) -> slang_rhi::Result<()>,
    ) -> Result<()> {
        let submit = || {
            let mut encoder = self.queue().create_command_encoder()?;
            record(&mut encoder)?;
            self.queue().submit([encoder.finish()?])
        };
        submit().map_err(|error| from_rhi(operation, call, error))
    }
}

fn adapters(device_type: slang_rhi::DeviceType) -> Result<Vec<Adapter>> {
    slang_rhi::adapters(device_type).map_err(|error| {
        Error::new(ErrorKind::NoAdapter, FIND_ADAPTER)
            .with_detail("slang-rhi cannot list the adapters".to_owned())
            .with_source(error)
    })
}

fn names(adapters: &[Adapter]) -> Vec<String> {
    adapters
        .iter()
        .map(|adapter| adapter.name().to_owned())
        .collect()
}

/// Returns the adapter that `selection` selects among the adapters of the
/// device type `device_type`, or `None` for the adapter that slang-rhi
/// chooses.
fn select_adapter(
    selection: &AdapterSelection,
    device_type: DeviceType,
) -> Result<Option<Adapter>> {
    let wanted = match selection {
        AdapterSelection::Default => return Ok(None),
        AdapterSelection::Software => "no adapter is a software adapter".to_owned(),
        AdapterSelection::Name(name) => {
            format!("no adapter has a name that contains `{name}`")
        }
    };
    let adapters = adapters(rhi_device_type(device_type))?;
    let names = names(&adapters);
    let found = adapters.into_iter().find(|adapter| match selection {
        AdapterSelection::Software => adapter.adapter_type() == AdapterType::Software,
        AdapterSelection::Name(name) => adapter.name().contains(name.as_str()),
        AdapterSelection::Default => true,
    });
    match found {
        Some(adapter) => Ok(Some(adapter)),
        None => Err(
            Error::new(ErrorKind::NoAdapter, FIND_ADAPTER).with_detail(no_adapter_detail(
                &wanted,
                device_type,
                &names,
            )),
        ),
    }
}

/// What a device type may lack, which [`refuse`] checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Offer {
    /// Render pipelines, which neither CUDA nor the CPU offers.
    Rendering,
    /// Textures and samplers, which the CPU does not offer.
    Textures,
    /// The generation of mip levels by a draw or by a kernel that writes a
    /// texture, which neither CUDA nor the CPU offers.
    MipGeneration,
    /// Dispatches whose arguments the device reads from a buffer, which the CPU
    /// does not offer.
    IndirectDispatch,
}

/// Fails with [`ErrorKind::Unsupported`] and a detail that names the device
/// type when a device of `device_type` does not offer `offer`, which
/// `operation` needs.
fn refuse(device_type: DeviceType, offer: Offer, operation: &'static str) -> Result<()> {
    match lacks(device_type, offer) {
        None => Ok(()),
        Some((name, what)) => Err(Error::new(ErrorKind::Unsupported, operation)
            .with_detail(format!("a device of the type {name} offers no {what}"))),
    }
}

/// Returns the name of `device_type` and what it lacks when a device of it
/// does not offer `offer`, or `None` when it does.
fn lacks(device_type: DeviceType, offer: Offer) -> Option<(&'static str, &'static str)> {
    match (device_type, offer) {
        (DeviceType::Platform, _) => None,
        #[cfg(feature = "cuda")]
        (DeviceType::Cuda, Offer::Rendering) => Some(("CUDA", "render pipelines")),
        #[cfg(feature = "cuda")]
        (DeviceType::Cuda, Offer::MipGeneration) => Some((
            "CUDA",
            "render pipelines and no textures that a kernel writes",
        )),
        #[cfg(feature = "cuda")]
        (DeviceType::Cuda, Offer::Textures | Offer::IndirectDispatch) => None,
        #[cfg(feature = "cpu")]
        (DeviceType::Cpu, Offer::Rendering) => Some(("CPU", "render pipelines")),
        #[cfg(feature = "cpu")]
        (DeviceType::Cpu, Offer::Textures | Offer::MipGeneration) => {
            Some(("CPU", "textures or samplers"))
        }
        #[cfg(feature = "cpu")]
        (DeviceType::Cpu, Offer::IndirectDispatch) => Some(("CPU", "indirect dispatches")),
    }
}

#[cfg(test)]
mod tests;
