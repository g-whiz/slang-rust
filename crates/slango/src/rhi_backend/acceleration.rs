use std::rc::Rc;

use slang_rhi::{
    AccelerationStructure, AccelerationStructureBuildDesc, AccelerationStructureBuildFlags,
    AccelerationStructureBuildInputProceduralPrimitives, AccelerationStructureBuildInputTriangles,
    AccelerationStructureBuildInputs, AccelerationStructureBuildMode,
    AccelerationStructureCopyMode, AccelerationStructureGeometryFlags, AccelerationStructureKind,
    AccelerationStructureSizes, BufferDesc, BufferUsage, CommandEncoder, CompactedSizeQuery,
    DeviceType, InstanceBuffer,
};

use super::device::Device;
use super::error::{Call, from_rhi};
use super::geometry_features::offered;
use crate::acceleration::{
    BUILD_BLAS, BUILD_TLAS, BuildOptions, BuildPreference, COMPACT, Geometries, InstanceFlags,
    RayTracingSupport, UPDATE,
};
use crate::error::{Error, ErrorKind, Result};

mod micromap;
mod spheres;

use micromap::BuiltMicromap;

/// The acceleration structure of slang-rhi of a [`crate::Blas`] or a
/// [`crate::Tlas`], with the query of its compacted size when its options
/// allow a compaction.
#[derive(Clone, Debug)]
pub(crate) struct Structure {
    handle: AccelerationStructure,
    query: Option<Rc<CompactedSizeQuery>>,
    /// The opacity micromap of each geometry of the build of a bottom-level
    /// structure that allows an update, by the position of the geometry, which
    /// an update links again. Every other structure has none, and the handle
    /// keeps the micromaps that its build linked alive.
    micromaps: Rc<[Option<BuiltMicromap>]>,
}

pub(crate) type Blas = Structure;
pub(crate) type Tlas = Structure;

/// The record of one instance of a top-level structure, which the instance
/// buffer of slang-rhi holds.
pub(crate) type InstanceRecord<'a> = slang_rhi::AccelerationStructureInstanceDesc<'a>;

/// Returns the record of an instance of `blas` with the checked fields.
pub(crate) fn instance_record(
    blas: &Structure,
    transform: [[f32; 4]; 3],
    id: u32,
    mask: u8,
    hit_group_offset: u32,
    flags: InstanceFlags,
) -> InstanceRecord<'_> {
    slang_rhi::AccelerationStructureInstanceDesc::new(&blas.handle, transform)
        .with_id(id)
        .with_mask(mask)
        .with_hit_group_offset(hit_group_offset)
        .with_flags(instance_flags(flags))
}

impl Structure {
    /// Copies the checked geometries to the device, builds a bottom-level
    /// structure of them, and submits the build.
    pub(crate) fn build_blas(
        device: &Device,
        geometries: &Geometries<'_>,
        options: BuildOptions,
    ) -> Result<Self> {
        check_feature(device, BUILD_BLAS)?;
        spheres::check_optix(device.info().device_type(), geometries)?;
        let micromaps = micromap::build(device, geometries)?;
        let built = with_bottom_inputs(device, geometries, &micromaps, BUILD_BLAS, |inputs| {
            Self::build(
                device,
                inputs,
                build_flags(options),
                AccelerationStructureKind::BottomLevel,
                BUILD_BLAS,
            )
        })?;
        let micromaps = if options.allow_update {
            micromaps.into()
        } else {
            Rc::default()
        };
        Ok(Self { micromaps, ..built })
    }

    /// Writes the records of the checked instances to the device, builds a
    /// top-level structure of them, and submits the build.
    pub(crate) fn build_tlas(
        device: &Device,
        instances: &[InstanceRecord<'_>],
        options: BuildOptions,
    ) -> Result<Self> {
        check_feature(device, BUILD_TLAS)?;
        let buffer = instance_buffer(device, instances, BUILD_TLAS)?;
        Self::build(
            device,
            top_inputs(&buffer),
            build_flags(options),
            AccelerationStructureKind::TopLevel,
            BUILD_TLAS,
        )
    }

    /// Refits the bottom-level structure in place to the checked geometries,
    /// whose shape the caller checked to be that of its build.
    pub(crate) fn update_blas(&self, device: &Device, geometries: &Geometries<'_>) -> Result<()> {
        check_feature(device, UPDATE)?;
        with_bottom_inputs(device, geometries, &self.micromaps, UPDATE, |inputs| {
            record(device, self, inputs, Some(&self.handle), None, UPDATE)
        })
    }

    /// Refits the top-level structure in place to the checked instances, as
    /// many as its build had, of which the one at the position `other` is the
    /// first that names another bottom-level structure than before.
    pub(crate) fn update_tlas(
        &self,
        device: &Device,
        instances: &[InstanceRecord<'_>],
        other: Option<usize>,
    ) -> Result<()> {
        check_feature(device, UPDATE)?;
        check_references(device.info().device_type(), other)?;
        let buffer = instance_buffer(device, instances, UPDATE)?;
        record(
            device,
            self,
            top_inputs(&buffer),
            Some(&self.handle),
            None,
            UPDATE,
        )
    }

    /// Waits for the device, and copies the structure into a new one of the
    /// compacted size of its last build or update.
    ///
    /// A structure that is itself a compacted copy, and that no build or
    /// update has changed since, has no measured size, so it is copied in
    /// its own size, which is already compact.
    pub(crate) fn compact(&self, device: &Device) -> Result<Self> {
        check_feature(device, COMPACT)?;
        let rhi = device.rhi_device();
        device
            .queue()
            .wait_on_host()
            .map_err(|error| failed(COMPACT, error))?;
        let measured = match &self.query {
            Some(query) => query.read().map_err(|error| failed(COMPACT, error))?,
            None => None,
        };
        let (size, mode) = match measured {
            Some(size) => (size, AccelerationStructureCopyMode::Compact),
            None => (self.handle.size(), AccelerationStructureCopyMode::Clone),
        };
        let structure = rhi
            .create_acceleration_structure(self.handle.kind(), size, self.handle.flags())
            .map_err(|error| failed(COMPACT, error))?;
        let query = rhi
            .create_compacted_size_query()
            .map_err(|error| failed(COMPACT, error))?;
        device.submit(COMPACT, Call::Other, |encoder| {
            encoder.copy_acceleration_structure(&structure, &self.handle, mode)
        })?;
        Ok(Self {
            handle: structure,
            query: Some(Rc::new(query)),
            micromaps: Rc::clone(&self.micromaps),
        })
    }

    /// Creates a structure of the kind `kind` of the size that a build of
    /// `inputs` needs, with a query of its compacted size when `flags` allow a
    /// compaction, and records and submits the build.
    fn build(
        device: &Device,
        inputs: AccelerationStructureBuildInputs<'_>,
        flags: AccelerationStructureBuildFlags,
        kind: AccelerationStructureKind,
        operation: &'static str,
    ) -> Result<Self> {
        let failed = |error| failed(operation, error);
        let rhi = device.rhi_device();
        let sizes = rhi
            .acceleration_structure_sizes(&inputs, flags)
            .map_err(failed)?;
        let structure = rhi
            .create_acceleration_structure(kind, sizes.acceleration_structure_size(), flags)
            .map_err(failed)?;
        let query = if flags.contains(AccelerationStructureBuildFlags::ALLOW_COMPACTION) {
            Some(Rc::new(rhi.create_compacted_size_query().map_err(failed)?))
        } else {
            None
        };
        let built = Self {
            handle: structure,
            query,
            micromaps: Rc::default(),
        };
        record(device, &built, inputs, None, Some(sizes), operation)?;
        Ok(built)
    }

    /// Returns the acceleration structure of slang-rhi.
    pub(super) fn rhi_structure(&self) -> &AccelerationStructure {
        &self.handle
    }
}

impl Device {
    /// Returns the features of ray tracing that slang-rhi reports for the
    /// device.
    pub(crate) fn ray_tracing_support(&self) -> RayTracingSupport {
        let info = self.info();
        RayTracingSupport::new(
            info.acceleration_structures(),
            info.ray_tracing(),
            info.ray_queries(),
            offered(info),
        )
    }
}

/// Fails with [`ErrorKind::Unsupported`] before any call into slang-rhi when
/// the device offers no acceleration structures.
fn check_feature(device: &Device, operation: &'static str) -> Result<()> {
    if device.info().acceleration_structures() {
        return Ok(());
    }
    Err(
        Error::new(ErrorKind::Unsupported, operation).with_detail(format!(
            "the device on {} lacks the feature AccelerationStructure of slang-rhi",
            device.adapter_name()
        )),
    )
}

/// Fails with [`ErrorKind::Unsupported`] when an update on a CUDA device
/// changes the bottom-level structure of an instance, at the position
/// `other`, because OptiX cannot change its handle in an update.
fn check_references(device_type: DeviceType, other: Option<usize>) -> Result<()> {
    match other {
        Some(position) if device_type == DeviceType::Cuda => {
            Err(Error::new(ErrorKind::Unsupported, UPDATE).with_detail(format!(
                "the instance {position} names another bottom-level acceleration structure than before, which an update on a CUDA device cannot change, so build the top-level acceleration structure again with `Tlas::new`"
            )))
        }
        _ => Ok(()),
    }
}

fn failed(operation: &'static str, error: slang_rhi::Error) -> Error {
    from_rhi(operation, Call::Other, error)
}

/// Returns the error of a data type of slang-rhi that took the data of the
/// geometry at `position`, which the detail names, with the error of
/// slang-rhi, which names the element, as its source.
fn refused(operation: &'static str, position: usize, error: slang_rhi::Error) -> Error {
    from_rhi(operation, Call::HostData, error).with_detail(format!(
        "slang-rhi cannot take the data of the geometry {position} of the bottom-level acceleration structure"
    ))
}

/// Returns the build flags of slang-rhi of the options.
fn build_flags(options: BuildOptions) -> AccelerationStructureBuildFlags {
    let mut flags = match options.preference {
        BuildPreference::FastTrace => AccelerationStructureBuildFlags::PREFER_FAST_TRACE,
        BuildPreference::FastBuild => AccelerationStructureBuildFlags::PREFER_FAST_BUILD,
    };
    if options.allow_update {
        flags |= AccelerationStructureBuildFlags::ALLOW_UPDATE;
    }
    if options.allow_compaction {
        flags |= AccelerationStructureBuildFlags::ALLOW_COMPACTION;
    }
    flags
}

/// Returns the geometry flags of slang-rhi of a geometry that is opaque or
/// not.
fn geometry_flags(opaque: bool) -> AccelerationStructureGeometryFlags {
    if opaque {
        AccelerationStructureGeometryFlags::OPAQUE
    } else {
        AccelerationStructureGeometryFlags::empty()
    }
}

/// Records one build of `inputs` into `destination`, an update of its own
/// contents when `source` is given, with a scratch buffer of its own and the
/// query of `destination`, in one command buffer, and submits it. It takes
/// the scratch size from `sizes` when the caller has asked slang-rhi for the
/// sizes already, and asks slang-rhi otherwise.
///
/// Each build has its own scratch buffer and command buffer, because
/// slang-rhi orders no two builds of one command buffer that share a scratch
/// buffer on Vulkan. A global barrier follows an update, because slang-rhi
/// orders no later read with an update in place there.
fn record(
    device: &Device,
    destination: &Structure,
    inputs: AccelerationStructureBuildInputs<'_>,
    source: Option<&AccelerationStructure>,
    sizes: Option<AccelerationStructureSizes>,
    operation: &'static str,
) -> Result<()> {
    let failed = |error| failed(operation, error);
    let rhi = device.rhi_device();
    let flags = destination.handle.flags();
    let sizes = match sizes {
        Some(sizes) => sizes,
        None => rhi
            .acceleration_structure_sizes(&inputs, flags)
            .map_err(failed)?,
    };
    let scratch_size = match source {
        Some(_) => sizes.update_scratch_size(),
        None => sizes.scratch_size(),
    };
    let scratch = rhi
        .create_buffer(
            &BufferDesc::new(scratch_size.max(1), BufferUsage::UNORDERED_ACCESS),
            None,
        )
        .map_err(failed)?;
    let mut build = AccelerationStructureBuildDesc::new(&destination.handle, inputs, &scratch)
        .with_flags(flags);
    if let Some(source) = source {
        build = build.with_mode(AccelerationStructureBuildMode::Update { source });
    }
    if let Some(query) = &destination.query {
        build = build.with_compacted_size_query(query);
    }
    device.submit(operation, Call::Other, |encoder| {
        record_ordered(
            encoder,
            source,
            |encoder| encoder.build_acceleration_structure(&build),
            CommandEncoder::global_barrier,
        )
    })
}

/// Records the build that `build` records, and after it the barrier that
/// `barrier` records when the build is an update of `source`.
///
/// It takes the two calls as functions, so that a test without a device can
/// observe their order.
fn record_ordered<E, S>(
    encoder: &mut E,
    source: Option<&S>,
    build: impl FnOnce(&mut E) -> slang_rhi::Result<()>,
    barrier: impl FnOnce(&mut E),
) -> slang_rhi::Result<()> {
    build(encoder)?;
    if source.is_some() {
        barrier(encoder);
    }
    Ok(())
}

/// Copies the data of the checked geometries into buffers of build inputs on
/// the device, and runs `f` with the inputs of a build of them, which link the
/// micromap at the position of each geometry of `micromaps`.
fn with_bottom_inputs<R>(
    device: &Device,
    geometries: &Geometries<'_>,
    micromaps: &[Option<BuiltMicromap>],
    operation: &'static str,
    f: impl FnOnce(AccelerationStructureBuildInputs<'_>) -> Result<R>,
) -> Result<R> {
    match geometries {
        Geometries::Triangles(list) => {
            let mut buffers = Vec::with_capacity(list.len());
            for geometry in list {
                let vertices = geometry
                    .vertices
                    .iter()
                    .flatten()
                    .map(|value| value.to_ne_bytes());
                let vertices = input_buffer(
                    device,
                    geometry.vertices.len().saturating_mul(3),
                    vertices,
                    operation,
                )?;
                let indices = geometry
                    .indices
                    .map(|(indices, count)| {
                        let bytes = indices.iter().map(|index| index.to_ne_bytes());
                        input_buffer(device, indices.len(), bytes, operation)
                            .map(|buffer| (buffer, count))
                    })
                    .transpose()?;
                buffers.push((vertices, indices));
            }
            let inputs: Vec<AccelerationStructureBuildInputTriangles<'_>> = list
                .iter()
                .zip(&buffers)
                .enumerate()
                .map(|(position, (geometry, (vertices, indices)))| {
                    let triangles = AccelerationStructureBuildInputTriangles::new(
                        vertices,
                        geometry.vertex_count,
                    )
                    .with_flags(geometry_flags(geometry.opaque));
                    let triangles = match indices {
                        Some((indices, count)) => triangles.with_indices(indices, *count),
                        None => triangles,
                    };
                    Ok(match micromaps.get(position) {
                        Some(Some(micromap)) => {
                            triangles.with_opacity_micromap(micromap.link(operation)?)
                        }
                        Some(None) | None => triangles,
                    })
                })
                .collect::<Result<_>>()?;
            f(AccelerationStructureBuildInputs::Triangles(&inputs))
        }
        Geometries::Aabbs(list) => {
            let mut buffers = Vec::with_capacity(list.len());
            for geometry in list {
                let corners = geometry
                    .boxes
                    .iter()
                    .flat_map(|aabb| aabb.min.iter().chain(&aabb.max))
                    .map(|value| value.to_ne_bytes());
                let count = geometry.boxes.len().saturating_mul(6);
                buffers.push(input_buffer(device, count, corners, operation)?);
            }
            let inputs: Vec<AccelerationStructureBuildInputProceduralPrimitives<'_>> = list
                .iter()
                .zip(&buffers)
                .map(|(geometry, boxes)| {
                    AccelerationStructureBuildInputProceduralPrimitives::new(boxes, geometry.count)
                        .with_flags(geometry_flags(geometry.opaque))
                })
                .collect();
            f(AccelerationStructureBuildInputs::ProceduralPrimitives(
                &inputs,
            ))
        }
        Geometries::Spheres(list) => spheres::with_spheres(device, list, operation, f),
        Geometries::LinearSweptSpheres(list) => {
            spheres::with_linear_swept_spheres(device, list, operation, f)
        }
    }
}

/// Creates a buffer of build inputs that holds the bytes of the `count`
/// 32-bit values `values`, each in the byte order of the host, copied once
/// into a vector of that size.
fn input_buffer(
    device: &Device,
    count: usize,
    values: impl Iterator<Item = [u8; 4]>,
    operation: &'static str,
) -> Result<slang_rhi::Buffer> {
    let mut bytes = Vec::with_capacity(count.saturating_mul(4));
    for value in values {
        bytes.extend_from_slice(&value);
    }
    let size = u64::try_from(bytes.len()).map_err(|error| {
        Error::new(ErrorKind::InvalidArgument, operation)
            .with_detail(format!(
                "{} bytes of build inputs do not fit the size of a buffer",
                bytes.len()
            ))
            .with_source(error)
    })?;
    let desc = BufferDesc::new(size, BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT);
    device
        .rhi_device()
        .create_buffer(&desc, Some(&bytes))
        .map_err(|error| failed(operation, error))
}

/// Writes the records of the checked instances into an instance buffer of
/// slang-rhi.
fn instance_buffer(
    device: &Device,
    instances: &[InstanceRecord<'_>],
    operation: &'static str,
) -> Result<InstanceBuffer> {
    device
        .rhi_device()
        .create_instance_buffer(instances)
        .map_err(|error| failed(operation, error))
}

/// Returns the flags of slang-rhi of the flags of an instance, which have the
/// same values.
fn instance_flags(flags: InstanceFlags) -> slang_rhi::AccelerationStructureInstanceFlags {
    slang_rhi::AccelerationStructureInstanceFlags::from_bits_retain(flags.bits())
}

fn top_inputs(buffer: &InstanceBuffer) -> AccelerationStructureBuildInputs<'_> {
    AccelerationStructureBuildInputs::Instances {
        buffer,
        count: buffer.count(),
    }
}

#[cfg(test)]
mod tests;
