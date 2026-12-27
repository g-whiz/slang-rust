use std::sync::Arc;

use crate::device::{AdapterSelection, DeviceOptions, DeviceType, no_adapter_detail};
use crate::error::{Error, ErrorKind, Result};
use crate::texture::TextureLimits;

const FIND_ADAPTER: &str = "find a GPU adapter";

/// The features with which a device filters, blends, and draws into more
/// formats of floating-point numbers, which a device has when its adapter
/// offers them.
const FORMAT_FEATURES: ::wgpu::Features = ::wgpu::Features::FLOAT32_FILTERABLE
    .union(::wgpu::Features::FLOAT32_BLENDABLE)
    .union(::wgpu::Features::RG11B10UFLOAT_RENDERABLE);

/// The wgpu device of a [`crate::Device`] with the queue through which it
/// submits work.
#[derive(Clone)]
pub(crate) struct Device {
    handle: ::wgpu::Device,
    queue: ::wgpu::Queue,
    adapter_name: Arc<str>,
}

impl Device {
    /// Succeeds, because every device of the backend has render pipelines.
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "the device of the backend rhi reads its device type and can fail, and both backends offer the same method"
    )]
    pub(crate) fn check_rendering(&self, _operation: &'static str) -> Result<()> {
        Ok(())
    }

    /// Succeeds, because every device of the backend has textures and
    /// samplers.
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "the device of the backend rhi reads its device type and can fail, and both backends offer the same method"
    )]
    pub(crate) fn check_textures(&self, _operation: &'static str) -> Result<()> {
        Ok(())
    }

    /// Succeeds, because every device of the backend draws into textures.
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "the device of the backend rhi reads its device type and can fail, and both backends offer the same method"
    )]
    pub(crate) fn check_mip_generation(&self, _operation: &'static str) -> Result<()> {
        Ok(())
    }

    pub(crate) fn new(options: &DeviceOptions) -> Result<Self> {
        if options.bindless_limits.is_some() {
            return Err(
                Error::new(ErrorKind::Unsupported, "request a device").with_detail(
                    "the option `bindless_limits` needs the feature `rhi` of slango".to_owned(),
                ),
            );
        }
        let adapter = select_adapter(&instance(), &options.adapter)?;
        request_device(&adapter)
    }

    /// Returns the names of the adapters, all of which are of the one device
    /// type that the backend has.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "slang-rhi can fail to list the adapters, and shared code calls both backends"
    )]
    pub(crate) fn adapter_names(_device_type: DeviceType) -> Result<Vec<String>> {
        Ok(names(&adapters(&instance())))
    }

    pub(crate) fn from_wgpu(device: ::wgpu::Device, queue: ::wgpu::Queue) -> Self {
        Self {
            adapter_name: device.adapter_info().name.into(),
            handle: device,
            queue,
        }
    }

    pub(crate) fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    pub(crate) fn wgpu_device(&self) -> &::wgpu::Device {
        &self.handle
    }

    pub(crate) fn wgpu_queue(&self) -> &::wgpu::Queue {
        &self.queue
    }

    /// Returns the size in bytes of the largest buffer that the device
    /// allows.
    pub(crate) fn max_buffer_size(&self) -> u64 {
        self.handle.limits().max_buffer_size
    }

    /// Returns the largest number of texels of each shape along one axis, and
    /// of layers, that the device allows.
    pub(crate) fn texture_limits(&self) -> TextureLimits {
        let limits = self.handle.limits();
        TextureLimits {
            dimension_2d: limits.max_texture_dimension_2d,
            dimension_3d: limits.max_texture_dimension_3d,
            dimension_cube: limits.max_texture_dimension_2d,
            layers: limits.max_texture_array_layers,
        }
    }

    /// Returns the largest number of storage buffers that the device binds
    /// to one kernel.
    pub(crate) fn max_storage_buffers(&self) -> u32 {
        self.handle.limits().max_storage_buffers_per_shader_stage
    }

    /// Returns the size in bytes of the largest storage buffer that the
    /// device binds.
    pub(crate) fn max_storage_buffer_size(&self) -> u64 {
        self.handle.limits().max_storage_buffer_binding_size
    }

    /// Returns the size in bytes of the groupshared memory of a kernel that
    /// the device allows, which always has some here.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "a device of the backend rhi can have no groupshared memory, and shared code calls both"
    )]
    pub(crate) fn max_groupshared_size(&self) -> Option<u32> {
        Some(self.handle.limits().max_compute_workgroup_storage_size)
    }

    /// Returns whether the device cannot run an entry point that declares a
    /// pointer without a use of it, which the SPIR-V of Slang does not hold.
    #[expect(
        clippy::unused_self,
        reason = "the answer of a device of the backend rhi depends on its device type, and shared code calls both"
    )]
    pub(crate) fn refuses_declared_pointers(&self) -> bool {
        false
    }

    /// Returns the largest number of thread groups of one dispatch along
    /// each axis that the device allows.
    pub(crate) fn max_workgroups(&self) -> [u32; 3] {
        [self.handle.limits().max_compute_workgroups_per_dimension; 3]
    }
}

/// Runs `create` inside error scopes for every filter of wgpu and returns the
/// first error that it raised, so that no error reaches wgpu's handler of
/// uncaptured errors, which panics by default.
pub(super) fn scoped<T>(
    device: &::wgpu::Device,
    create: impl FnOnce() -> T,
) -> (T, Option<::wgpu::Error>) {
    let validation = device.push_error_scope(::wgpu::ErrorFilter::Validation);
    let internal = device.push_error_scope(::wgpu::ErrorFilter::Internal);
    let out_of_memory = device.push_error_scope(::wgpu::ErrorFilter::OutOfMemory);
    let value = create();
    let out_of_memory = pollster::block_on(out_of_memory.pop());
    let internal = pollster::block_on(internal.pop());
    let validation = pollster::block_on(validation.pop());
    (value, validation.or(internal).or(out_of_memory))
}

fn instance() -> ::wgpu::Instance {
    ::wgpu::Instance::new(::wgpu::InstanceDescriptor {
        backends: ::wgpu::Backends::PRIMARY,
        ..::wgpu::InstanceDescriptor::new_without_display_handle()
    })
}

fn adapters(instance: &::wgpu::Instance) -> Vec<::wgpu::Adapter> {
    pollster::block_on(instance.enumerate_adapters(::wgpu::Backends::PRIMARY))
}

fn names(adapters: &[::wgpu::Adapter]) -> Vec<String> {
    adapters
        .iter()
        .map(|adapter| adapter.get_info().name)
        .collect()
}

fn select_adapter(
    instance: &::wgpu::Instance,
    selection: &AdapterSelection,
) -> Result<::wgpu::Adapter> {
    match selection {
        AdapterSelection::Default => request_adapter(instance, false),
        AdapterSelection::Software => request_adapter(instance, true).map_err(|error| {
            error.with_detail(no_adapter_detail(
                "no adapter is a software adapter",
                DeviceType::Platform,
                &names(&adapters(instance)),
            ))
        }),
        AdapterSelection::Name(name) => {
            let adapters = adapters(instance);
            let names = names(&adapters);
            first_name_containing(&names, name)
                .and_then(|index| adapters.into_iter().nth(index))
                .ok_or_else(|| {
                    Error::new(ErrorKind::NoAdapter, FIND_ADAPTER).with_detail(no_adapter_detail(
                        &format!("no adapter has a name that contains `{name}`"),
                        DeviceType::Platform,
                        &names,
                    ))
                })
        }
    }
}

fn first_name_containing(names: &[String], text: &str) -> Option<usize> {
    names.iter().position(|name| name.contains(text))
}

fn request_adapter(
    instance: &::wgpu::Instance,
    force_fallback_adapter: bool,
) -> Result<::wgpu::Adapter> {
    let options = ::wgpu::RequestAdapterOptions {
        force_fallback_adapter,
        ..::wgpu::RequestAdapterOptions::default()
    };
    pollster::block_on(instance.request_adapter(&options))
        .map_err(|error| Error::new(ErrorKind::NoAdapter, FIND_ADAPTER).with_source(error))
}

fn request_device(adapter: &::wgpu::Adapter) -> Result<Device> {
    let required_features = adapter.features() & (::wgpu::Features::IMMEDIATES | FORMAT_FEATURES);
    let offered = adapter.limits();
    let max_immediate_size = if required_features.contains(::wgpu::Features::IMMEDIATES) {
        offered.max_immediate_size
    } else {
        0
    };
    let descriptor = ::wgpu::DeviceDescriptor {
        label: Some("slango"),
        required_features,
        required_limits: ::wgpu::Limits {
            max_immediate_size,
            max_storage_buffers_per_shader_stage: offered.max_storage_buffers_per_shader_stage,
            max_storage_buffer_binding_size: offered.max_storage_buffer_binding_size,
            max_buffer_size: offered.max_buffer_size,
            ..::wgpu::Limits::default()
        },
        ..::wgpu::DeviceDescriptor::default()
    };
    let (device, queue) =
        pollster::block_on(adapter.request_device(&descriptor)).map_err(|error| {
            Error::new(ErrorKind::DeviceRequest, "request a device")
                .with_detail(format!(
                    "the adapter `{}` refused it",
                    adapter.get_info().name
                ))
                .with_source(error)
        })?;
    Ok(Device::from_wgpu(device, queue))
}

#[cfg(test)]
mod tests;
