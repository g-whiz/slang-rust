use std::rc::Rc;

use slang_rhi::{
    CommandEncoder, HitGroupDesc, RayTracingPipelineDesc, RayTracingSizes, ShaderProgram,
    ShaderTable, ShaderTableDesc,
};

use super::batch::Batch;
use super::device::Device;
use super::error::{Call, from_rhi};
use super::geometry_features::{rhi_flags, rhi_intersection};
use super::kernel::{Failure, Scope, attach, submit_work, unaddressable, write};
use super::module::{Module, RayTracingEntryPoint};
use super::render::BindingKey;
use crate::call::{Given, Plan, Subject};
use crate::error::{Error, ErrorKind, Result};
use crate::layout::{Binding, Messages, RayTracingLayout, RayTracingStage};
use crate::ray_tracing::{CREATE, HitGroup, RayTracingSnapshot};

/// The shader program, ray tracing pipeline, and shader table of slang-rhi
/// of a [`crate::RayTracingPipeline`].
#[derive(Clone)]
pub(crate) struct RayTracingPipeline {
    objects: Rc<Objects>,
}

struct Objects {
    pipeline: slang_rhi::RayTracingPipeline,
    table: ShaderTable,
    _program: ShaderProgram,
    /// The scope of each binding of the merged snapshot, in the order of the
    /// bindings, which is the global parameters for every binding.
    scopes: Vec<Scope>,
}

impl RayTracingPipeline {
    /// Returns the key of each binding of `layout`, whose bindings all sit
    /// among the global parameters.
    pub(crate) fn binding_keys(layout: &RayTracingLayout) -> Vec<BindingKey> {
        layout.bindings.iter().map(BindingKey::global).collect()
    }

    /// Checks that slang-rhi can address the parameters of the entry points
    /// of `snapshot`, whose layouts are `layouts` in the same order, then
    /// links the composition of `module` with them in its session, and
    /// creates the shader program, the ray tracing pipeline with the hit
    /// groups of `snapshot` in their order, and the shader table of the lists
    /// of `snapshot` in their order.
    pub(crate) fn create(
        device: &Device,
        module: &Module,
        snapshot: &RayTracingSnapshot,
        layouts: &[&RayTracingLayout],
    ) -> Result<Self> {
        let entries = snapshot
            .entry_points
            .iter()
            .zip(layouts)
            .map(|((stage, name), layout)| Ok((entry_point(module, *stage, name)?, *layout)))
            .collect::<Result<Vec<_>>>()?;
        check_addressable(&entries)?;
        if snapshot.uses_heap
            && let Some(lack) = device.lacks_bindless()
        {
            return Err(
                Error::new(ErrorKind::Unsupported, CREATE).with_detail(format!(
                    "an entry point of the pipeline reaches a resource through a handle, and {lack}"
                )),
            );
        }
        let session = module.compile_session();
        let linked = module.composition().link(
            entries.iter().map(|(entry, _)| entry.index),
            &Messages::default(),
        )?;
        let failed = |error| {
            from_rhi(CREATE, Call::Other, error)
                .with_detail("slang-rhi cannot create the ray tracing pipeline".to_owned())
        };
        let program = session.create_shader_program(&linked).map_err(failed)?;
        let hit_groups: Vec<HitGroupDesc<'_>> = snapshot
            .hit_groups
            .iter()
            .map(|group| {
                let mut desc = HitGroupDesc::new(group.name());
                if let Some(name) = group.closest_hit() {
                    desc = desc.with_closest_hit(name);
                }
                if let Some(name) = group.any_hit() {
                    desc = desc.with_any_hit(name);
                }
                if let Some(name) = group.intersection() {
                    desc = desc.with_intersection(name);
                }
                let built_in = snapshot
                    .built_in_intersections
                    .iter()
                    .find(|(name, _)| name == group.name());
                if let Some((_, intersection)) = built_in {
                    desc = desc.with_built_in_intersection(rhi_intersection(*intersection));
                }
                desc
            })
            .collect();
        let limits = snapshot.limits;
        let desc = RayTracingPipelineDesc::new(
            &hit_groups,
            RayTracingSizes {
                max_payload_size: limits.payload_size,
                max_attribute_size: limits.attribute_size,
            },
        )
        .with_max_recursion(limits.recursion)
        .with_flags(rhi_flags(snapshot.flags));
        let rhi = device.rhi_device();
        let pipeline = rhi
            .create_ray_tracing_pipeline(&program, &desc)
            .map_err(failed)?;
        let ray_generation = as_strs(&snapshot.ray_generation);
        let miss = as_strs(&snapshot.miss);
        let callable = as_strs(&snapshot.callable);
        let group_names: Vec<&str> = snapshot.hit_groups.iter().map(HitGroup::name).collect();
        let table = rhi
            .create_shader_table(
                &program,
                &ShaderTableDesc::new(&ray_generation)
                    .with_miss(&miss)
                    .with_hit_groups(&group_names)
                    .with_callable(&callable),
            )
            .map_err(failed)?;
        Ok(Self {
            objects: Rc::new(Objects {
                pipeline,
                table,
                _program: program,
                scopes: vec![None; snapshot.bindings.len()],
            }),
        })
    }

    /// Returns the largest extent of a dispatch of rays along each axis that
    /// slang-rhi allows on `device`: the largest number of thread groups of a
    /// compute dispatch times the largest size of a thread group along the
    /// same axis, or the largest numbers when the device does not report both.
    #[expect(
        clippy::unused_self,
        reason = "the pipeline of the backend wgpu cannot exist, and both backends offer the same method"
    )]
    pub(crate) fn max_ray_extents(&self, device: &Device) -> [u64; 3] {
        let info = device.info();
        let (Some(groups), Some(sizes)) = (
            info.max_compute_dispatch_thread_groups(),
            info.max_compute_thread_group_size(),
        ) else {
            return [u64::MAX; 3];
        };
        let (groups, sizes) = (groups.map(u64::from), sizes.map(u64::from));
        [
            groups[0] * sizes[0],
            groups[1] * sizes[1],
            groups[2] * sizes[2],
        ]
    }

    /// Records one dispatch of `size` rays of the trace `subject`, as
    /// [`RayTracingPipeline::record_pass`] does, and submits it.
    #[expect(
        clippy::too_many_arguments,
        reason = "a trace hands the backend the checked parts of its dispatch, as a call does"
    )]
    pub(crate) fn trace(
        &self,
        device: &Device,
        subject: Subject<'_>,
        bindings: &[Binding],
        plan: &Plan,
        given: Given<'_, '_>,
        ray_generation: usize,
        size: [u32; 3],
    ) -> Result<()> {
        submit_work(device, subject, plan.uses_heap, |encoder| {
            self.record_pass(encoder, bindings, plan, given, ray_generation, size)
        })
    }

    /// Records one ray tracing pass with one dispatch of `size` rays from the
    /// ray generation record at the position `ray_generation` of the shader
    /// table, with the tables of `given` attached and the arguments of `plan`
    /// written into the root object of the pipeline, whose bindings are
    /// `bindings`.
    fn record_pass(
        &self,
        encoder: &mut CommandEncoder,
        bindings: &[Binding],
        plan: &Plan,
        given: Given<'_, '_>,
        ray_generation: usize,
        size: [u32; 3],
    ) -> std::result::Result<(), Failure> {
        let index = u32::try_from(ray_generation).map_err(|_overflow| {
            Failure::Mismatch(format!(
                "the ray generation record {ray_generation} is past the records that slang-rhi addresses"
            ))
        })?;
        attach(encoder, given.tables)?;
        encoder.ray_tracing_pass(|pass| {
            pass.bind_pipeline(&self.objects.pipeline, &self.objects.table, |root| {
                write(
                    root,
                    bindings,
                    &self.objects.scopes,
                    plan,
                    given.arguments,
                    None,
                )
            })?;
            pass.dispatch_rays(index, size).map_err(Failure::from)
        })
    }
}

impl Batch {
    /// Records what [`RayTracingPipeline::trace`] submits.
    #[expect(
        clippy::too_many_arguments,
        reason = "a trace hands the backend the checked parts of its dispatch, as a call does"
    )]
    pub(crate) fn trace(
        &mut self,
        pipeline: &RayTracingPipeline,
        subject: Subject<'_>,
        bindings: &[Binding],
        plan: &Plan,
        given: Given<'_, '_>,
        ray_generation: usize,
        size: [u32; 3],
    ) -> Result<()> {
        self.record(subject, plan.uses_heap, given.tables, |_device, encoder| {
            pipeline.record_pass(encoder, bindings, plan, given, ray_generation, size)
        })
    }
}

impl Device {
    /// Fails with [`ErrorKind::Unsupported`] before any call into slang-rhi
    /// when the device offers no ray tracing pipelines.
    pub(crate) fn check_ray_tracing_pipelines(&self, operation: &'static str) -> Result<()> {
        if self.info().ray_tracing() {
            return Ok(());
        }
        Err(
            Error::new(ErrorKind::Unsupported, operation).with_detail(format!(
                "the device on {} lacks the feature RayTracing of slang-rhi",
                self.adapter_name()
            )),
        )
    }
}

/// Returns the usable entry point of a ray tracing stage named `name`, which
/// the module keeps for every usable record that the checks of the builder
/// found.
fn entry_point<'m>(
    module: &'m Module,
    stage: RayTracingStage,
    name: &str,
) -> Result<&'m RayTracingEntryPoint> {
    module.ray_tracing_entry_point(name, stage).ok_or_else(|| {
        Error::new(ErrorKind::Backend, CREATE)
            .with_detail(format!("the load kept no {} named `{name}`", stage.noun()))
    })
}

/// Fails with [`ErrorKind::UnsupportedParameter`] on the first used binding
/// of an entry point of `entries`, each with its layout, that a trace does
/// not set, as [`unaddressable`] finds it.
fn check_addressable(entries: &[(&RayTracingEntryPoint, &RayTracingLayout)]) -> Result<()> {
    for (entry, layout) in entries {
        if let Some((path, what)) = unaddressable(layout.bindings.iter().zip(&entry.places)) {
            return Err(
                Error::new(ErrorKind::UnsupportedParameter, CREATE).with_detail(format!(
                    "the parameter `{path}` of the entry point `{}` is {what}, which slango with the feature `rhi` does not support",
                    entry.name
                )),
            );
        }
    }
    Ok(())
}

/// Returns the names of `list` as string slices, which the descriptors of
/// slang-rhi take.
fn as_strs(list: &[String]) -> Vec<&str> {
    list.iter().map(String::as_str).collect()
}
