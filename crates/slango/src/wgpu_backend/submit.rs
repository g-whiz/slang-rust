use super::device::{Device, scoped};
use crate::buffer::byte_count;
use crate::call::{Argument, CallArgument, Plan, Source, Subject};
use crate::error::{Error, ErrorKind, Result};
use crate::layout::Binding;
use crate::texture::{TexelKind, TextureFacts};
use std::borrow::Cow;

/// Records the work of `subject` with `record` in one command encoder with the
/// label `label` and submits it, and reports every error that wgpu raises
/// meanwhile as an error of `subject`.
pub(super) fn submit_work(
    device: &Device,
    subject: Subject<'_>,
    label: Option<&str>,
    record: impl FnOnce(&mut ::wgpu::CommandEncoder),
) -> Result<()> {
    let wgpu_device = device.wgpu_device();
    let ((), error) = scoped(wgpu_device, || {
        let mut encoder =
            wgpu_device.create_command_encoder(&::wgpu::CommandEncoderDescriptor { label });
        record(&mut encoder);
        device.wgpu_queue().submit([encoder.finish()]);
    });
    let Some(error) = error else {
        return Ok(());
    };
    let work = match subject {
        Subject::Kernel(_) | Subject::Function(_) => "dispatch",
        Subject::Pipeline { .. } | Subject::RayTracing(_) => subject.request(),
    };
    Err(Error::new(ErrorKind::Backend, subject.operation())
        .with_detail(format!("wgpu rejected the {work} of {subject}"))
        .with_source(error))
}

/// Checks that every texture that `plan` binds to one of `bindings` suits the
/// layouts that slango gives wgpu for a pipeline without a sampler that
/// compares, in which every texture of floating-point numbers is one whose
/// texels a sampler can filter.
///
/// It fails with [`ErrorKind::InvalidArgument`] for a depth texture, which suits
/// only another parameter, and with [`ErrorKind::Unsupported`] for a format that
/// the device cannot filter.
pub(super) fn check_sampled<P: AsRef<Binding>>(
    subject: Subject<'_>,
    bindings: &[P],
    plan: &Plan,
    arguments: &[(Cow<'_, str>, CallArgument<'_>)],
) -> Result<()> {
    for entry in &plan.entries {
        let Source::Argument(argument) = &entry.source else {
            continue;
        };
        let (Some(binding), Some((_, Argument::Texture(bound)))) =
            (bindings.get(entry.binding), arguments.get(*argument))
        else {
            continue;
        };
        check_filterable(subject, &binding.as_ref().path, &bound.facts)?;
    }
    Ok(())
}

fn check_filterable(subject: Subject<'_>, path: &str, facts: &TextureFacts) -> Result<()> {
    let format = facts.format;
    let (kind, detail) = if format.is_depth() {
        (
            ErrorKind::InvalidArgument,
            format!(
                "the texture bound to the parameter `{path}` of {subject} has the depth format {format:?}, which the feature `wgpu` reads only in {} with a `SamplerComparisonState`",
                subject.runner()
            ),
        )
    } else if format.kind() == TexelKind::Float && !facts.filterable {
        (
            ErrorKind::Unsupported,
            format!(
                "the texture bound to the parameter `{path}` of {subject} has the format {format:?}, whose texels the device cannot filter, and the feature `wgpu` reads no such texture"
            ),
        )
    } else {
        return Ok(());
    };
    Err(Error::new(kind, subject.operation()).with_detail(detail))
}

/// Returns the entries of `plan` of each set, each as its binding index in
/// the set and what it holds, from set 0 to the last set with a used
/// binding, where `bindings` are the bindings of the kernel or render
/// pipeline of the plan, ordered by set and binding.
///
/// These are the sets of the bind group layouts that the load or the
/// creation of the render pipeline created, and a set between used sets
/// holds no entry.
pub(super) fn group_entries<'p, P: AsRef<Binding>>(
    bindings: &[P],
    plan: &'p Plan,
) -> Vec<Vec<(u32, &'p Source)>> {
    let placed: Vec<(u32, u32, &Source)> = plan
        .entries
        .iter()
        .filter_map(|entry| {
            let binding = bindings.get(entry.binding)?.as_ref();
            Some((binding.set, binding.index, &entry.source))
        })
        .collect();
    let Some(last_set) = placed.iter().map(|(set, _, _)| *set).max() else {
        return Vec::new();
    };
    (0..=last_set)
        .map(|set| {
            placed
                .iter()
                .filter(|(of, _, _)| *of == set)
                .map(|&(_, index, source)| (index, source))
                .collect()
        })
        .collect()
}

/// Creates the uniform buffers and the bind group of each set that `plan`
/// binds, from the `bindings` and the bind group `layouts` of a kernel or
/// render pipeline and the buffers, textures, and samplers of `arguments`.
pub(super) fn bind_groups<P: AsRef<Binding>>(
    device: &::wgpu::Device,
    label: &str,
    bindings: &[P],
    plan: &Plan,
    layouts: &[::wgpu::BindGroupLayout],
    arguments: &[(Cow<'_, str>, CallArgument<'_>)],
) -> Vec<::wgpu::BindGroup> {
    let groups = group_entries(bindings, plan);
    let uniforms: Vec<Vec<Option<::wgpu::Buffer>>> = groups
        .iter()
        .map(|entries| {
            entries
                .iter()
                .map(|(_, source)| match source {
                    Source::Uniform(bytes) => Some(uniform_buffer(device, label, bytes)),
                    Source::Argument(_) => None,
                })
                .collect()
        })
        .collect();
    groups
        .iter()
        .zip(&uniforms)
        .zip(layouts)
        .map(|((entries, uniforms), layout)| {
            let entries: Vec<::wgpu::BindGroupEntry<'_>> = entries
                .iter()
                .zip(uniforms)
                .filter_map(|(&(index, source), uniform)| {
                    let resource = match (source, uniform) {
                        (Source::Uniform(_), Some(buffer)) => buffer.as_entire_binding(),
                        (Source::Argument(argument), _) => resource_of(arguments, *argument)?,
                        (Source::Uniform(_), None) => return None,
                    };
                    Some(::wgpu::BindGroupEntry {
                        binding: index,
                        resource,
                    })
                })
                .collect();
            device.create_bind_group(&::wgpu::BindGroupDescriptor {
                label: Some(label),
                layout,
                entries: &entries,
            })
        })
        .collect()
}

/// Creates a uniform buffer that holds `bytes`.
///
/// A buffer that wgpu fails to create cannot be mapped, and wgpu reports the
/// failure in the error scope around the work, so the bytes are then not
/// written.
fn uniform_buffer(device: &::wgpu::Device, label: &str, bytes: &[u8]) -> ::wgpu::Buffer {
    let size = byte_count(bytes.len())
        .next_multiple_of(::wgpu::COPY_BUFFER_ALIGNMENT)
        .max(::wgpu::COPY_BUFFER_ALIGNMENT);
    let buffer = device.create_buffer(&::wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: ::wgpu::BufferUsages::UNIFORM,
        mapped_at_creation: true,
    });
    if let Ok(mut view) = buffer.get_mapped_range_mut(..) {
        view.slice(..bytes.len()).copy_from_slice(bytes);
    }
    buffer.unmap();
    buffer
}

fn resource_of<'a>(
    arguments: &[(Cow<'_, str>, CallArgument<'a>)],
    index: usize,
) -> Option<::wgpu::BindingResource<'a>> {
    match arguments.get(index) {
        Some((_, Argument::Buffer(bound) | Argument::Gradient(Ok(bound)))) => {
            Some(bound.handle.wgpu_buffer().as_entire_binding())
        }
        Some((_, Argument::Texture(bound))) => Some(::wgpu::BindingResource::TextureView(
            bound.handle.wgpu_view(),
        )),
        Some((_, Argument::Sampler(bound))) => Some(::wgpu::BindingResource::Sampler(
            bound.handle.wgpu_sampler(),
        )),
        Some((_, Argument::Tlas(bound))) => match *bound.handle {},
        Some((_, Argument::CooperativeVectorMatrix(bound))) => match *bound.handle {},
        Some((
            _,
            Argument::Value(_)
            | Argument::Gradient(Err(_))
            | Argument::Address(_)
            | Argument::Handle(_),
        ))
        | None => None,
    }
}

#[cfg(test)]
mod tests;
