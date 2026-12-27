use std::borrow::Cow;
use std::sync::Arc;

use super::device::{Device, scoped};
use super::kernel::{layout_entries, needs_derived_layouts, pipeline_error_kind};
use super::module::Module;
use super::submit::{bind_groups, check_sampled, submit_work};
use super::texture::to_wgpu;
use crate::call::Subject;
use crate::draw::{Counts, Recording};
use crate::error::{ErrorKind, Result};
use crate::layout::{Binding, RenderStage, Scalar, UsableRender, Usage};
use crate::render::{
    BindingKeys, Blend, CullMode, Names, PipelineSnapshot, RenderPipelineOptions, SlotKey, Stages,
    StepMode, VertexInput, stage_word,
};
use crate::texture::DepthFormat;

/// The wgpu bind group layouts and render pipeline of a
/// [`crate::RenderPipeline`].
#[derive(Clone)]
pub(crate) struct RenderPipeline {
    bind_group_layouts: Arc<[::wgpu::BindGroupLayout]>,
    pipeline: ::wgpu::RenderPipeline,
    /// Whether wgpu derived the layouts from the code of the entry points, as
    /// [`needs_derived_layouts`] states.
    derived: bool,
}

/// The vertex buffer of one used attribute, at the position of its slot.
#[derive(Debug, PartialEq)]
struct VertexBuffer {
    attribute: ::wgpu::VertexAttribute,
    step_mode: ::wgpu::VertexStepMode,
}

/// The key by which the bindings of the two entry points of a render
/// pipeline merge: the set and the binding, by which wgpu groups the
/// bindings into bind groups.
pub(crate) type BindingKey = SlotKey;

impl RenderPipeline {
    /// Returns the key of each binding of both entry points.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "both backends share one signature, and the backend rhi fails when its load kept no entry point of a name"
    )]
    pub(crate) fn binding_keys(
        _module: &Module,
        vertex_record: &UsableRender,
        fragment_record: &UsableRender,
        _names: Names<'_>,
    ) -> Result<BindingKeys<BindingKey>> {
        let keys = |record: &UsableRender| record.layout.bindings.iter().map(SlotKey::of).collect();
        Ok(BindingKeys {
            vertex: keys(vertex_record),
            fragment: keys(fragment_record),
        })
    }

    /// Creates both shader modules, the layouts, and the render pipeline on
    /// the device.
    pub(crate) fn create(
        device: &Device,
        _module: &Module,
        vertex_record: &UsableRender,
        fragment_record: &UsableRender,
        names: Names<'_>,
        snapshot: &PipelineSnapshot,
        _keys: &[BindingKey],
    ) -> Result<Self> {
        for (record, stage, name) in [
            (vertex_record, RenderStage::Vertex, names.vertex),
            (fragment_record, RenderStage::Fragment, names.fragment),
        ] {
            if record.layout.uses_heap {
                return Err(names.error(
                    ErrorKind::UnsupportedParameter,
                    &format!(
                        "the {} entry point `{name}` reaches a resource through a handle, and bindless resources need the feature `rhi` of slango",
                        stage_word(stage)
                    ),
                ));
            }
        }
        let wgpu_device = device.wgpu_device();
        let vertex_module = shader_module(wgpu_device, vertex_record, names, RenderStage::Vertex)?;
        let fragment_module =
            shader_module(wgpu_device, fragment_record, names, RenderStage::Fragment)?;
        let label = Some(names.vertex);
        let ((bind_group_layouts, pipeline_layout), error) = scoped(wgpu_device, || {
            let used: Vec<(&Binding, ::wgpu::ShaderStages)> = snapshot
                .bindings
                .iter()
                .filter(|binding| binding.binding.usage == Usage::Used)
                .map(|binding| (&binding.binding, shader_stages(binding.visibility)))
                .collect();
            let bind_group_layouts: Vec<::wgpu::BindGroupLayout> = layout_entries(&used)
                .iter()
                .map(|entries| {
                    wgpu_device.create_bind_group_layout(&::wgpu::BindGroupLayoutDescriptor {
                        label,
                        entries,
                    })
                })
                .collect();
            let layout_refs: Vec<Option<&::wgpu::BindGroupLayout>> =
                bind_group_layouts.iter().map(Some).collect();
            let pipeline_layout =
                wgpu_device.create_pipeline_layout(&::wgpu::PipelineLayoutDescriptor {
                    label,
                    bind_group_layouts: &layout_refs,
                    immediate_size: 0,
                });
            (bind_group_layouts, pipeline_layout)
        });
        if let Some(error) = error {
            return Err(names
                .error(
                    pipeline_error_kind(&error),
                    "the backend failed to create the layouts of the pipeline",
                )
                .with_source(error));
        }
        let buffers = vertex_buffers(&snapshot.inputs, names)?;
        let buffer_layouts = vertex_buffer_layouts(&buffers);
        let targets = [Some(colour_target(&snapshot.options))];
        let derived = needs_derived_layouts(&snapshot.bindings);
        let (pipeline, error) = scoped(wgpu_device, || {
            wgpu_device.create_render_pipeline(&::wgpu::RenderPipelineDescriptor {
                label,
                layout: (!derived).then_some(&pipeline_layout),
                vertex: ::wgpu::VertexState {
                    module: &vertex_module,
                    entry_point: Some(names.vertex),
                    compilation_options: ::wgpu::PipelineCompilationOptions::default(),
                    buffers: &buffer_layouts,
                },
                primitive: primitive(&snapshot.options),
                depth_stencil: depth_stencil(snapshot.options.depth_format),
                multisample: ::wgpu::MultisampleState::default(),
                fragment: Some(::wgpu::FragmentState {
                    module: &fragment_module,
                    entry_point: Some(names.fragment),
                    compilation_options: ::wgpu::PipelineCompilationOptions::default(),
                    targets: &targets,
                }),
                multiview_mask: None,
                cache: None,
            })
        });
        if let Some(error) = error {
            return Err(names
                .error(
                    render_pipeline_error_kind(&error),
                    "the backend rejected the render pipeline",
                )
                .with_source(error));
        }
        let bind_group_layouts = if derived {
            derived_layouts(wgpu_device, &pipeline, bind_group_layouts.len(), names)?
        } else {
            bind_group_layouts
        };
        Ok(Self {
            bind_group_layouts: bind_group_layouts.into(),
            pipeline,
            derived,
        })
    }

    /// Records each of `recordings` in a pass of its own and submits them
    /// together, and reports every error that wgpu raises as an error of
    /// `subject`.
    pub(crate) fn draw(
        &self,
        device: &Device,
        subject: Subject<'_>,
        recordings: &[(Recording<'_, '_>, Counts)],
    ) -> Result<()> {
        if !self.derived {
            for (recording, _counts) in recordings {
                check_sampled(
                    subject,
                    recording.bindings,
                    &recording.plan.plan,
                    recording.arguments,
                )?;
            }
        }
        let label = recordings
            .first()
            .map(|(recording, _counts)| recording.label);
        submit_work(device, subject, label, |encoder| {
            for (recording, counts) in recordings {
                self.record(device.wgpu_device(), encoder, recording, *counts);
            }
        })
    }

    fn record(
        &self,
        device: &::wgpu::Device,
        encoder: &mut ::wgpu::CommandEncoder,
        recording: &Recording<'_, '_>,
        counts: Counts,
    ) {
        let label = Some(recording.label);
        let bind_groups = bind_groups(
            device,
            recording.label,
            recording.bindings,
            &recording.plan.plan,
            &self.bind_group_layouts,
            recording.arguments,
        );
        let colour = [recording
            .target
            .map(|target| ::wgpu::RenderPassColorAttachment {
                view: target.handle.wgpu_view(),
                depth_slice: None,
                resolve_target: None,
                ops: ::wgpu::Operations {
                    load: recording
                        .clear
                        .map_or(::wgpu::LoadOp::Load, |[r, g, b, a]| {
                            ::wgpu::LoadOp::Clear(::wgpu::Color {
                                r: f64::from(r),
                                g: f64::from(g),
                                b: f64::from(b),
                                a: f64::from(a),
                            })
                        }),
                    store: ::wgpu::StoreOp::Store,
                },
            })];
        let depth = recording
            .depth
            .map(|depth| ::wgpu::RenderPassDepthStencilAttachment {
                view: depth.handle.wgpu_view(),
                depth_ops: Some(::wgpu::Operations {
                    load: recording
                        .clear_depth
                        .map_or(::wgpu::LoadOp::Load, ::wgpu::LoadOp::Clear),
                    store: ::wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            });
        let mut pass = encoder.begin_render_pass(&::wgpu::RenderPassDescriptor {
            label,
            color_attachments: &colour,
            depth_stencil_attachment: depth,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipeline);
        for (set, group) in (0_u32..).zip(&bind_groups) {
            pass.set_bind_group(set, group, &[]);
        }
        for &(slot, index) in &recording.plan.vertex_buffers {
            pass.set_vertex_buffer(
                slot,
                recording.vertices[index].1.handle.wgpu_buffer().slice(..),
            );
        }
        match recording.indices {
            Some(indices) => {
                pass.set_index_buffer(indices.wgpu_buffer().slice(..), ::wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..counts.count, 0, 0..counts.instances);
            }
            None => pass.draw(0..counts.count, 0..counts.instances),
        }
    }
}

/// Returns the bind group layouts of the first `sets` sets that wgpu derived
/// for `pipeline`.
fn derived_layouts(
    device: &::wgpu::Device,
    pipeline: &::wgpu::RenderPipeline,
    sets: usize,
    names: Names<'_>,
) -> Result<Vec<::wgpu::BindGroupLayout>> {
    let (layouts, error) = scoped(device, || {
        (0_u32..)
            .take(sets)
            .map(|set| pipeline.get_bind_group_layout(set))
            .collect()
    });
    match error {
        Some(error) => Err(names
            .error(
                pipeline_error_kind(&error),
                "the backend derived no layouts of the pipeline",
            )
            .with_source(error)),
        None => Ok(layouts),
    }
}

fn shader_stages(stages: Stages) -> ::wgpu::ShaderStages {
    let mut out = ::wgpu::ShaderStages::NONE;
    if stages.vertex {
        out |= ::wgpu::ShaderStages::VERTEX;
    }
    if stages.fragment {
        out |= ::wgpu::ShaderStages::FRAGMENT;
    }
    out
}

fn step_mode(mode: StepMode) -> ::wgpu::VertexStepMode {
    match mode {
        StepMode::Vertex => ::wgpu::VertexStepMode::Vertex,
        StepMode::Instance => ::wgpu::VertexStepMode::Instance,
    }
}

/// Returns the vertex format of an attribute of a scalar type with a number
/// of components, or `None` when no vertex format holds it.
fn vertex_format(scalar: Scalar, components: u32) -> Option<::wgpu::VertexFormat> {
    use ::wgpu::VertexFormat as F;
    let formats = match scalar {
        Scalar::Float32 => [F::Float32, F::Float32x2, F::Float32x3, F::Float32x4],
        Scalar::Int32 => [F::Sint32, F::Sint32x2, F::Sint32x3, F::Sint32x4],
        Scalar::Uint32 => [F::Uint32, F::Uint32x2, F::Uint32x3, F::Uint32x4],
        Scalar::Bool => return None,
    };
    let index = usize::try_from(components.checked_sub(1)?).ok()?;
    formats.get(index).copied()
}

/// Returns one vertex buffer for each used attribute, in the order of their
/// slots, with the attribute at offset 0.
///
/// It fails with [`ErrorKind::UnsupportedParameter`] on the first used
/// attribute whose type no vertex format holds, because the slots count
/// every used attribute and a dropped one would shift the later slots.
fn vertex_buffers(inputs: &[VertexInput], names: Names<'_>) -> Result<Vec<VertexBuffer>> {
    inputs
        .iter()
        .filter(|input| input.slot.is_some())
        .map(|input| {
            let attribute = &input.attribute;
            let format = vertex_format(attribute.scalar, attribute.components).ok_or_else(|| {
                names.error(
                    ErrorKind::UnsupportedParameter,
                    &format!(
                        "Slang reports the vertex attribute `{}` with a type that no vertex format holds",
                        attribute.path
                    ),
                )
            })?;
            Ok(VertexBuffer {
                attribute: ::wgpu::VertexAttribute {
                    format,
                    offset: 0,
                    shader_location: attribute.location,
                },
                step_mode: step_mode(input.step_mode),
            })
        })
        .collect()
}

/// Returns the wgpu layouts of the vertex buffers, one for each slot from 0,
/// each with a stride equal to the size of its attribute's format.
fn vertex_buffer_layouts(buffers: &[VertexBuffer]) -> Vec<Option<::wgpu::VertexBufferLayout<'_>>> {
    buffers
        .iter()
        .map(|buffer| {
            Some(::wgpu::VertexBufferLayout {
                array_stride: buffer.attribute.format.size(),
                step_mode: buffer.step_mode,
                attributes: std::slice::from_ref(&buffer.attribute),
            })
        })
        .collect()
}

/// Creates the shader module of one entry point inside an error scope, and
/// fails with [`ErrorKind::UnsupportedShader`] when the backend rejects it.
fn shader_module(
    device: &::wgpu::Device,
    record: &UsableRender,
    names: Names<'_>,
    stage: RenderStage,
) -> Result<::wgpu::ShaderModule> {
    let name = match stage {
        RenderStage::Vertex => names.vertex,
        RenderStage::Fragment => names.fragment,
    };
    let (module, error) = scoped(device, || {
        device.create_shader_module(::wgpu::ShaderModuleDescriptor {
            label: Some(name),
            source: ::wgpu::ShaderSource::SpirV(Cow::Borrowed(&record.spirv)),
        })
    });
    match error {
        Some(error) => Err(names
            .error(
                ErrorKind::UnsupportedShader,
                &format!(
                    "the backend rejected the SPIR-V of the {} entry point `{name}`",
                    stage_word(stage)
                ),
            )
            .with_source(error)),
        None => Ok(module),
    }
}

/// Returns the kind of the error when wgpu raises `error` while it creates
/// the render pipeline itself: a validation error reports a mismatch between
/// the two stages, such as of their varyings, which only a change of the
/// shader fixes.
fn render_pipeline_error_kind(error: &::wgpu::Error) -> ErrorKind {
    match error {
        ::wgpu::Error::Internal { .. } | ::wgpu::Error::Validation { .. } => {
            ErrorKind::UnsupportedShader
        }
        ::wgpu::Error::OutOfMemory { .. } => ErrorKind::Backend,
    }
}

fn colour_target(options: &RenderPipelineOptions) -> ::wgpu::ColorTargetState {
    ::wgpu::ColorTargetState {
        format: to_wgpu(options.colour_format.into()),
        blend: blend_state(options.blend),
        write_mask: ::wgpu::ColorWrites::ALL,
    }
}

fn blend_state(blend: Blend) -> Option<::wgpu::BlendState> {
    match blend {
        Blend::Replace => None,
        Blend::Alpha => Some(::wgpu::BlendState::ALPHA_BLENDING),
    }
}

fn primitive(options: &RenderPipelineOptions) -> ::wgpu::PrimitiveState {
    ::wgpu::PrimitiveState {
        topology: ::wgpu::PrimitiveTopology::TriangleList,
        front_face: ::wgpu::FrontFace::Ccw,
        cull_mode: cull_face(options.cull_mode),
        ..::wgpu::PrimitiveState::default()
    }
}

fn cull_face(cull_mode: CullMode) -> Option<::wgpu::Face> {
    match cull_mode {
        CullMode::None => None,
        CullMode::Back => Some(::wgpu::Face::Back),
    }
}

fn depth_stencil(depth_format: Option<DepthFormat>) -> Option<::wgpu::DepthStencilState> {
    depth_format.map(|format| ::wgpu::DepthStencilState {
        format: to_wgpu(format.into()),
        depth_write_enabled: Some(true),
        depth_compare: Some(::wgpu::CompareFunction::Less),
        stencil: ::wgpu::StencilState::default(),
        bias: ::wgpu::DepthBiasState::default(),
    })
}

#[cfg(test)]
mod tests;
