use std::borrow::Cow;
use std::num::NonZeroU64;
use std::sync::Arc;

use super::device::{Device, scoped};
use super::submit::{bind_groups, check_sampled, submit_work};
use super::texture::view_dimension;
use crate::call::{Dispatch, Subject};
use crate::error::{Error, ErrorKind, Result};
use crate::layout::{Access, Binding, KernelLayout, Resource, Usage};
use crate::texture::TexelKind;

pub(super) const LOAD: &str = "load a Slang module";

/// The wgpu bind group layouts and compute pipeline of a
/// [`crate::Kernel`].
#[derive(Clone)]
pub(crate) struct Kernel {
    bind_group_layouts: Arc<[::wgpu::BindGroupLayout]>,
    pipeline: ::wgpu::ComputePipeline,
    /// Whether wgpu derived the layouts from the code of the kernel, as
    /// [`needs_derived_layouts`] states.
    derived: bool,
}

impl Kernel {
    /// Creates the shader module, the bind group layouts, and the compute
    /// pipeline of one compiled kernel on the device, which a message names as
    /// `subject`.
    pub(crate) fn create(
        device: &Device,
        layout: &KernelLayout,
        subject: Subject<'_>,
        spirv: Vec<u32>,
    ) -> Result<Self> {
        let wgpu_device = device.wgpu_device();
        let immediate_size = immediate_size(layout, wgpu_device)?;
        let name = layout.name.as_str();
        let (module, error) = scoped(wgpu_device, || {
            wgpu_device.create_shader_module(::wgpu::ShaderModuleDescriptor {
                label: Some(name),
                source: ::wgpu::ShaderSource::SpirV(Cow::Owned(spirv)),
            })
        });
        if let Some(error) = error {
            return Err(Error::new(ErrorKind::UnsupportedShader, LOAD)
                .with_detail(format!("the backend rejected the SPIR-V of {subject}"))
                .with_source(error));
        }
        let derived = needs_derived_layouts(&layout.bindings);
        let ((bind_group_layouts, pipeline), error) = scoped(wgpu_device, || {
            let entries = bind_group_layout_entries(layout);
            let create = |layout| {
                wgpu_device.create_compute_pipeline(&::wgpu::ComputePipelineDescriptor {
                    label: Some(name),
                    layout,
                    module: &module,
                    entry_point: Some(name),
                    compilation_options: ::wgpu::PipelineCompilationOptions::default(),
                    cache: None,
                })
            };
            if derived {
                let pipeline = create(None);
                let layouts = (0_u32..)
                    .zip(&entries)
                    .map(|(set, _)| pipeline.get_bind_group_layout(set))
                    .collect();
                return (layouts, pipeline);
            }
            let bind_group_layouts: Vec<::wgpu::BindGroupLayout> = entries
                .iter()
                .map(|entries| {
                    wgpu_device.create_bind_group_layout(&::wgpu::BindGroupLayoutDescriptor {
                        label: Some(name),
                        entries,
                    })
                })
                .collect();
            let layout_refs: Vec<Option<&::wgpu::BindGroupLayout>> =
                bind_group_layouts.iter().map(Some).collect();
            let pipeline_layout =
                wgpu_device.create_pipeline_layout(&::wgpu::PipelineLayoutDescriptor {
                    label: Some(name),
                    bind_group_layouts: &layout_refs,
                    immediate_size,
                });
            let pipeline = create(Some(&pipeline_layout));
            (bind_group_layouts, pipeline)
        });
        if let Some(error) = error {
            return Err(Error::new(pipeline_error_kind(&error), LOAD)
                .with_detail(format!(
                    "the backend failed to create the pipeline of {subject}"
                ))
                .with_source(error));
        }
        Ok(Self {
            bind_group_layouts: bind_group_layouts.into(),
            pipeline,
            derived,
        })
    }

    /// Records each of `dispatches` in a pass of its own and submits them
    /// together, and reports every error that wgpu raises.
    pub(crate) fn dispatch(
        &self,
        device: &Device,
        subject: Subject<'_>,
        layout: &KernelLayout,
        dispatches: &[Dispatch<'_, '_>],
    ) -> Result<()> {
        if !self.derived {
            for dispatch in dispatches {
                check_sampled(
                    subject,
                    &layout.bindings,
                    dispatch.plan,
                    dispatch.given.arguments,
                )?;
            }
        }
        submit_work(device, subject, Some(&layout.name), |encoder| {
            for dispatch in dispatches {
                self.record(device.wgpu_device(), encoder, layout, dispatch);
            }
        })
    }

    fn record(
        &self,
        device: &::wgpu::Device,
        encoder: &mut ::wgpu::CommandEncoder,
        layout: &KernelLayout,
        dispatch: &Dispatch<'_, '_>,
    ) {
        let Dispatch {
            plan,
            given,
            groups: [x, y, z],
        } = *dispatch;
        let name = layout.name.as_str();
        let bind_groups = bind_groups(
            device,
            name,
            &layout.bindings,
            plan,
            &self.bind_group_layouts,
            given.arguments,
        );
        let mut pass = encoder.begin_compute_pass(&::wgpu::ComputePassDescriptor {
            label: Some(name),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.pipeline);
        for (set, group) in (0_u32..).zip(&bind_groups) {
            pass.set_bind_group(set, group, &[]);
        }
        if !plan.immediates.is_empty() {
            pass.set_immediates(0, &plan.immediates);
        }
        pass.dispatch_workgroups(x, y, z);
    }
}

/// Returns the kind of the error when wgpu raises `error` while it creates
/// the layouts or the compute pipeline of a kernel, or the layouts of a
/// render pipeline.
pub(super) fn pipeline_error_kind(error: &::wgpu::Error) -> ErrorKind {
    match error {
        ::wgpu::Error::Internal { .. } => ErrorKind::UnsupportedShader,
        ::wgpu::Error::OutOfMemory { .. } | ::wgpu::Error::Validation { .. } => ErrorKind::Backend,
    }
}

/// Returns the size of the immediates of the kernel's pipeline layout, and
/// fails with [`ErrorKind::Unsupported`] when the device cannot pass them.
fn immediate_size(layout: &KernelLayout, device: &::wgpu::Device) -> Result<u32> {
    let Some(immediates) = &layout.immediates else {
        return Ok(0);
    };
    checked_immediate_size(
        &layout.name,
        device.features().contains(::wgpu::Features::IMMEDIATES),
        device.limits().max_immediate_size,
        immediates.size,
    )
}

/// Returns `size` as the size of the immediates of the kernel `name`, and
/// fails with [`ErrorKind::Unsupported`] when the device lacks the feature
/// or `size` exceeds the device's `limit`.
fn checked_immediate_size(name: &str, has_feature: bool, limit: u32, size: u64) -> Result<u32> {
    if !has_feature {
        return Err(Error::new(ErrorKind::Unsupported, LOAD).with_detail(format!(
            "the kernel `{name}` has `uniform` parameters, which need the feature IMMEDIATES that the device lacks"
        )));
    }
    match u32::try_from(size) {
        Ok(size) if size <= limit => Ok(size),
        _ => Err(Error::new(ErrorKind::Unsupported, LOAD).with_detail(format!(
            "the `uniform` parameters of the kernel `{name}` take {size} bytes of immediates, and the device allows {limit}"
        ))),
    }
}

/// Returns the entries of the bind group layout of each set of the kernel,
/// from set 0 to the last set with a binding that the kernel uses.
///
/// A binding that the kernel does not use has no entry, because the SPIR-V
/// that Slang generates omits it, and a set between used sets gets an empty
/// layout.
fn bind_group_layout_entries(layout: &KernelLayout) -> Vec<Vec<::wgpu::BindGroupLayoutEntry>> {
    let used: Vec<(&Binding, ::wgpu::ShaderStages)> = layout
        .bindings
        .iter()
        .filter(|binding| binding.usage == Usage::Used)
        .map(|binding| (binding, ::wgpu::ShaderStages::COMPUTE))
        .collect();
    layout_entries(&used)
}

/// Returns the entries of the bind group layout of each set, from set 0 to
/// the last set of the `used` bindings, each visible to its stages, with an
/// empty layout for a set that holds no used binding.
pub(super) fn layout_entries(
    used: &[(&Binding, ::wgpu::ShaderStages)],
) -> Vec<Vec<::wgpu::BindGroupLayoutEntry>> {
    let Some(last_set) = used.iter().map(|(binding, _)| binding.set).max() else {
        return Vec::new();
    };
    (0..=last_set)
        .map(|set| {
            used.iter()
                .filter(|(binding, _)| binding.set == set)
                .map(|&(binding, visibility)| ::wgpu::BindGroupLayoutEntry {
                    binding: binding.index,
                    visibility,
                    ty: binding_type(&binding.resource),
                    count: None,
                })
                .collect()
        })
        .collect()
}

/// Returns whether wgpu has to derive the bind group layouts of a pipeline
/// with these `bindings` from its code, because one that it uses is a sampler
/// that compares.
///
/// The code decides which textures such a sampler reads, and the layout of wgpu
/// tells them from the others, while reflection does not.
pub(super) fn needs_derived_layouts<P: AsRef<Binding>>(bindings: &[P]) -> bool {
    bindings.iter().map(AsRef::as_ref).any(|binding| {
        binding.usage == Usage::Used && binding.resource == Resource::Sampler { compares: true }
    })
}

/// Returns the wgpu binding type of a resource.
fn binding_type(resource: &Resource) -> ::wgpu::BindingType {
    let buffer = |ty, size| ::wgpu::BindingType::Buffer {
        ty,
        has_dynamic_offset: false,
        min_binding_size: NonZeroU64::new(size),
    };
    match resource {
        Resource::StorageBuffer { access, stride, .. } => buffer(
            ::wgpu::BufferBindingType::Storage {
                read_only: *access == Access::ReadOnly,
            },
            *stride,
        ),
        Resource::CooperativeVectorMatrix { access } => buffer(
            ::wgpu::BufferBindingType::Storage {
                read_only: *access == Access::ReadOnly,
            },
            0,
        ),
        Resource::UniformBuffer(block) => buffer(::wgpu::BufferBindingType::Uniform, block.size),
        Resource::Texture(ty) => ::wgpu::BindingType::Texture {
            sample_type: match ty.kind {
                TexelKind::Float => ::wgpu::TextureSampleType::Float { filterable: true },
                TexelKind::Sint => ::wgpu::TextureSampleType::Sint,
                TexelKind::Uint => ::wgpu::TextureSampleType::Uint,
            },
            view_dimension: view_dimension(ty.shape),
            multisampled: false,
        },
        Resource::Sampler { compares } => ::wgpu::BindingType::Sampler(if *compares {
            ::wgpu::SamplerBindingType::Comparison
        } else {
            ::wgpu::SamplerBindingType::Filtering
        }),
        Resource::AccelerationStructure => ::wgpu::BindingType::AccelerationStructure {
            vertex_return: false,
        },
    }
}

#[cfg(test)]
mod tests;
