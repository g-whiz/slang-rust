use std::ptr::NonNull;
use std::rc::Rc;

use slang_rhi_sys::{IBuffer, IDevice};

use super::sphere_data::{LinearSweptSpheresData, SphereData};
use super::{
    AccelerationStructureGeometryFlags, INDEX_SIZE, buffer_at, check_geometry_flags,
    check_input_buffer, check_layout, check_span,
};
use crate::buffer::{Buffer, Region};
use crate::device::DeviceType;
use crate::error::{Error, Operation, Result};

/// The size in bytes of the centre of one sphere, three `f32` values.
const POSITION_SIZE: u32 = 12;
/// The size in bytes of the radius of one sphere, an `f32`.
const RADIUS_SIZE: u32 = 4;

/// The centres and the radii of the spheres of a geometry, which are the
/// vertices of a geometry of linear swept spheres.
///
/// Each centre is three `f32` values and each radius is one, which a build
/// reads from buffers with the use
/// [`BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT`](crate::BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT).
/// One buffer may hold both. The crate does not read the buffers, so the
/// functions of this type are unsafe. [`SphereData`] and
/// [`LinearSweptSpheresData`] give the same geometry from host data without
/// unsafe code.
///
/// # Examples
///
/// This example describes spheres whose centre and radius are the four `f32`
/// values of one record:
///
/// ```no_run
/// use slang_rhi::{Buffer, SphereVertices};
///
/// /// # Safety
/// ///
/// /// `records` holds `count` records of three finite centre coordinates and
/// /// a finite radius that is not negative, from the recording of each build
/// /// that uses the result until the device has finished the build.
/// unsafe fn interleaved(records: &Buffer, count: u32) -> SphereVertices<'_> {
///     // SAFETY: with both layouts below, the device reads the records that
///     // the caller guarantees, and no build uses an earlier layout.
///     unsafe {
///         SphereVertices::new(records, records, count)
///             .with_position_layout(0, 16)
///             .with_radius_layout(12, 16)
///     }
/// }
/// # let _ = interleaved;
/// ```
#[derive(Clone, Copy, Debug)]
pub struct SphereVertices<'a> {
    positions: &'a Buffer,
    radii: &'a Buffer,
    count: u32,
    position_offset: u64,
    position_stride: u32,
    radius_offset: u64,
    radius_stride: u32,
}

impl<'a> SphereVertices<'a> {
    /// Creates `count` spheres whose centres start `positions`, 12 bytes
    /// apart, and whose radii start `radii`, 4 bytes apart.
    ///
    /// # Examples
    ///
    /// See the example of [`SphereVertices`].
    ///
    /// # Safety
    ///
    /// In each size query and build that uses the result with the layout of
    /// that use, every coordinate of the `count` centres is finite, and every
    /// one of the `count` radii is finite and not negative. This holds from
    /// the call that records the build until the device has finished it.
    /// Breaking this is undefined behaviour.
    #[must_use]
    pub unsafe fn new(positions: &'a Buffer, radii: &'a Buffer, count: u32) -> Self {
        Self::packed(positions, radii, count)
    }

    /// Returns a copy whose first centre starts `offset` bytes into its
    /// buffer and whose centres are `stride` bytes apart, which is at least
    /// 12. Both are multiples of 4.
    ///
    /// # Examples
    ///
    /// See the example of [`SphereVertices`].
    ///
    /// # Safety
    ///
    /// The centres of the new layout meet the condition of
    /// [`SphereVertices::new`]. Breaking this is undefined behaviour.
    #[must_use]
    pub unsafe fn with_position_layout(self, offset: u64, stride: u32) -> Self {
        Self {
            position_offset: offset,
            position_stride: stride,
            ..self
        }
    }

    /// Returns a copy whose first radius starts `offset` bytes into its
    /// buffer and whose radii are `stride` bytes apart, which is at least 4.
    /// Both are multiples of 4.
    ///
    /// # Examples
    ///
    /// See the example of [`SphereVertices`].
    ///
    /// # Safety
    ///
    /// The radii of the new layout meet the condition of
    /// [`SphereVertices::new`]. Breaking this is undefined behaviour.
    #[must_use]
    pub unsafe fn with_radius_layout(self, offset: u64, stride: u32) -> Self {
        Self {
            radius_offset: offset,
            radius_stride: stride,
            ..self
        }
    }

    /// Describes spheres whose centres and radii are tightly packed.
    fn packed(positions: &'a Buffer, radii: &'a Buffer, count: u32) -> Self {
        Self {
            positions,
            radii,
            count,
            position_offset: 0,
            position_stride: POSITION_SIZE,
            radius_offset: 0,
            radius_stride: RADIUS_SIZE,
        }
    }

    fn facts(&self) -> VertexFacts {
        VertexFacts {
            positions: Region::of(self.positions),
            radii: Region::of(self.radii),
            count: self.count,
            position_offset: self.position_offset,
            position_stride: self.position_stride,
            radius_offset: self.radius_offset,
            radius_stride: self.radius_stride,
        }
    }

    fn buffers(&self) -> VertexBuffers {
        VertexBuffers {
            positions: self.positions.as_non_null(),
            radii: self.radii.as_non_null(),
        }
    }
}

/// One geometry of spheres of a bottom-level acceleration structure, for a
/// device that [`DeviceInfo::spheres`](crate::DeviceInfo::spheres) reports.
///
/// The index of a primitive is the index of its sphere. A ray tracing
/// pipeline that traces the structure needs
/// [`RayTracingPipelineFlags::SPHERES`](crate::RayTracingPipelineFlags::SPHERES)
/// and a hit group with
/// [`BuiltInIntersection::Spheres`](crate::BuiltInIntersection::Spheres).
///
/// On a CUDA device, a structure that was built with a flag may not be traced
/// correctly, as
/// [`AccelerationStructureBuildFlags`](crate::AccelerationStructureBuildFlags)
/// states.
///
/// # Examples
///
/// This example returns the size of a structure of two spheres. It needs a
/// device with spheres, so it is compiled but not run:
///
/// ```no_run
/// use slang_rhi::{
///     AccelerationStructureBuildFlags, AccelerationStructureBuildInputSpheres,
///     AccelerationStructureBuildInputs, AccelerationStructureGeometryFlags, Device, SphereData,
/// };
///
/// fn size(device: &Device) -> slang_rhi::Result<u64> {
///     let spheres = SphereData::new(device, &[[0.0, 0.0, 3.0], [5.0, 0.0, 3.0]], &[1.0, 2.0])?;
///     let geometry = [AccelerationStructureBuildInputSpheres::from_data(&spheres)
///         .with_flags(AccelerationStructureGeometryFlags::OPAQUE)];
///     let sizes = device.acceleration_structure_sizes(
///         &AccelerationStructureBuildInputs::Spheres(&geometry),
///         AccelerationStructureBuildFlags::empty(),
///     )?;
///     Ok(sizes.acceleration_structure_size())
/// }
/// # let _ = size;
/// ```
#[derive(Clone, Copy, Debug)]
pub struct AccelerationStructureBuildInputSpheres<'a> {
    vertices: SphereVertices<'a>,
    flags: AccelerationStructureGeometryFlags,
}

impl<'a> AccelerationStructureBuildInputSpheres<'a> {
    /// Creates a geometry of the spheres `vertices` without flags.
    ///
    /// # Examples
    ///
    /// See the example of [`AccelerationStructureBuildInputSpheres`].
    #[must_use]
    pub fn new(vertices: SphereVertices<'a>) -> Self {
        Self {
            vertices,
            flags: AccelerationStructureGeometryFlags::empty(),
        }
    }

    /// Creates a geometry of the spheres `data` without flags.
    ///
    /// # Examples
    ///
    /// See the example of [`AccelerationStructureBuildInputSpheres`].
    #[must_use]
    pub fn from_data(data: &'a SphereData) -> Self {
        let (positions, radii, count) = data.vertices();
        Self::new(SphereVertices::packed(positions, radii, count))
    }

    /// Returns a copy with the flags `flags`.
    ///
    /// # Examples
    ///
    /// See the example of [`AccelerationStructureBuildInputSpheres`].
    #[must_use]
    pub fn with_flags(self, flags: AccelerationStructureGeometryFlags) -> Self {
        Self { flags, ..self }
    }

    /// Returns the buffers that a build of the geometry reads.
    pub(super) fn buffers(&self) -> [NonNull<IBuffer>; 2] {
        let buffers = self.vertices.buffers();
        [buffers.positions, buffers.radii]
    }

    pub(super) fn facts(&self) -> SphereFacts {
        SphereFacts {
            vertices: self.vertices.facts(),
            flags: self.flags,
        }
    }

    pub(super) fn to_raw(
        self,
        operation: Operation,
    ) -> Result<slang_rhi_sys::AccelerationStructureBuildInputSpheres> {
        raw_spheres(&self.facts(), self.vertices.buffers(), operation)
    }
}

/// How the indices of a geometry of linear swept spheres name its segments.
///
/// The enumeration is non-exhaustive, so a later version can add modes, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`AccelerationStructureBuildInputLinearSweptSpheres`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LinearSweptSpheresIndexingMode {
    /// Each pair of indices names the two vertices of one segment. OptiX
    /// does not take this mode.
    List,
    /// Each index `k` names the segment from the vertex `k` to the vertex
    /// `k + 1`. Every device with linear swept spheres takes this mode.
    Successive,
}

impl LinearSweptSpheresIndexingMode {
    fn to_raw(self) -> slang_rhi_sys::LinearSweptSpheresIndexingMode {
        match self {
            Self::List => slang_rhi_sys::LinearSweptSpheresIndexingMode::List,
            Self::Successive => slang_rhi_sys::LinearSweptSpheresIndexingMode::Successive,
        }
    }

    /// Returns the number of segments that `index_count` indices name.
    fn primitive_count(self, index_count: u32) -> u32 {
        match self {
            Self::List => index_count / 2,
            Self::Successive => index_count,
        }
    }
}

/// The spheres at the ends of the segments of a geometry of linear swept
/// spheres.
///
/// The enumeration is non-exhaustive, so a later version can add kinds, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`AccelerationStructureBuildInputLinearSweptSpheres`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LinearSweptSpheresEndCaps {
    /// No segment has caps. OptiX does not take this kind.
    None,
    /// Each chain of connected segments has caps at its ends. Every device
    /// with linear swept spheres takes this kind.
    #[default]
    Chained,
}

impl LinearSweptSpheresEndCaps {
    fn to_raw(self) -> slang_rhi_sys::LinearSweptSpheresEndCapsMode {
        match self {
            Self::None => slang_rhi_sys::LinearSweptSpheresEndCapsMode::None,
            Self::Chained => slang_rhi_sys::LinearSweptSpheresEndCapsMode::Chained,
        }
    }
}

/// One geometry of linear swept spheres of a bottom-level acceleration
/// structure, for a device that
/// [`DeviceInfo::linear_swept_spheres`](crate::DeviceInfo::linear_swept_spheres)
/// reports.
///
/// A segment is the volume that a sphere sweeps on the line from one vertex
/// to another while its radius changes linearly from that of the first to
/// that of the second. Segments that share vertices form a curve, such as a
/// strand of hair.
///
/// The indices are `u32` values from the start of a buffer with the use
/// [`BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT`](crate::BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT).
/// The crate does not read the indices, so
/// [`AccelerationStructureBuildInputLinearSweptSpheres::new`] is unsafe.
/// [`LinearSweptSpheresData`] gives the same geometry from host data without
/// unsafe code.
///
/// A ray tracing pipeline that traces the structure needs
/// [`RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES`](crate::RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES)
/// and a hit group with
/// [`BuiltInIntersection::LinearSweptSpheres`](crate::BuiltInIntersection::LinearSweptSpheres).
///
/// On a CUDA device, every ray misses a structure that was built with
/// [`AccelerationStructureBuildFlags::PREFER_FAST_BUILD`](crate::AccelerationStructureBuildFlags::PREFER_FAST_BUILD).
/// Build it with
/// [`AccelerationStructureBuildFlags::PREFER_FAST_TRACE`](crate::AccelerationStructureBuildFlags::PREFER_FAST_TRACE)
/// or without a preference.
/// [`AccelerationStructureBuildFlags`](crate::AccelerationStructureBuildFlags)
/// states the limit of the other flags.
///
/// # Examples
///
/// This example returns the size of a structure of one strand through three
/// vertices, whose two segments start at the vertices 0 and 1. It needs a
/// device with linear swept spheres, so it is compiled but not run:
///
/// ```no_run
/// use slang_rhi::{
///     AccelerationStructureBuildFlags, AccelerationStructureBuildInputLinearSweptSpheres,
///     AccelerationStructureBuildInputs, AccelerationStructureGeometryFlags, Device,
///     LinearSweptSpheresData, LinearSweptSpheresEndCaps, LinearSweptSpheresIndexingMode,
/// };
///
/// fn size(device: &Device) -> slang_rhi::Result<u64> {
///     let strand = LinearSweptSpheresData::new(
///         device,
///         &[[0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.5, 2.0, 0.0]],
///         &[0.1, 0.1, 0.05],
///         &[0, 1],
///         LinearSweptSpheresIndexingMode::Successive,
///     )?;
///     let geometry = [AccelerationStructureBuildInputLinearSweptSpheres::from_data(
///         &strand,
///     )
///     .with_end_caps(LinearSweptSpheresEndCaps::Chained)
///     .with_flags(AccelerationStructureGeometryFlags::OPAQUE)];
///     let sizes = device.acceleration_structure_sizes(
///         &AccelerationStructureBuildInputs::LinearSweptSpheres(&geometry),
///         AccelerationStructureBuildFlags::empty(),
///     )?;
///     Ok(sizes.acceleration_structure_size())
/// }
/// # let _ = size;
/// ```
#[derive(Clone, Copy, Debug)]
pub struct AccelerationStructureBuildInputLinearSweptSpheres<'a> {
    vertices: SphereVertices<'a>,
    indices: &'a Buffer,
    index_values: Option<&'a Rc<[u32]>>,
    index_count: u32,
    mode: LinearSweptSpheresIndexingMode,
    end_caps: LinearSweptSpheresEndCaps,
    flags: AccelerationStructureGeometryFlags,
}

impl<'a> AccelerationStructureBuildInputLinearSweptSpheres<'a> {
    /// Creates a geometry of the segments that the first `index_count`
    /// indices of `indices` name among `vertices` in the mode `mode`, with
    /// chained end caps and without flags.
    ///
    /// # Examples
    ///
    /// This example describes one strand of `count` vertices:
    ///
    /// ```no_run
    /// use slang_rhi::{
    ///     AccelerationStructureBuildInputLinearSweptSpheres, Buffer,
    ///     LinearSweptSpheresIndexingMode, SphereVertices,
    /// };
    ///
    /// /// # Safety
    /// ///
    /// /// `indices` holds the `u32` values from 0 to `count - 2`, from the
    /// /// recording of each build that uses the result until the device has
    /// /// finished the build.
    /// unsafe fn strand<'a>(
    ///     vertices: SphereVertices<'a>,
    ///     indices: &'a Buffer,
    ///     count: u32,
    /// ) -> AccelerationStructureBuildInputLinearSweptSpheres<'a> {
    ///     // SAFETY: the caller guarantees the indices, so each index and the
    ///     // next one name a vertex.
    ///     unsafe {
    ///         AccelerationStructureBuildInputLinearSweptSpheres::new(
    ///             vertices,
    ///             indices,
    ///             count - 1,
    ///             LinearSweptSpheresIndexingMode::Successive,
    ///         )
    ///     }
    /// }
    /// # let _ = strand;
    /// ```
    ///
    /// # Safety
    ///
    /// In each size query and build that uses the result, every index is below
    /// the count of `vertices`, and in the mode
    /// [`LinearSweptSpheresIndexingMode::Successive`] the index plus 1 is too.
    /// This holds from the call that records the build until the device has
    /// finished it.
    ///
    /// In each update that uses the result, the indices have the same values
    /// as those of the build that made the contents of the source.
    ///
    /// Breaking any of this is undefined behaviour.
    #[must_use]
    pub unsafe fn new(
        vertices: SphereVertices<'a>,
        indices: &'a Buffer,
        index_count: u32,
        mode: LinearSweptSpheresIndexingMode,
    ) -> Self {
        Self {
            vertices,
            indices,
            index_values: None,
            index_count,
            mode,
            end_caps: LinearSweptSpheresEndCaps::Chained,
            flags: AccelerationStructureGeometryFlags::empty(),
        }
    }

    /// Creates a geometry of the segments `data`, with chained end caps and
    /// without flags.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`AccelerationStructureBuildInputLinearSweptSpheres`].
    #[must_use]
    pub fn from_data(data: &'a LinearSweptSpheresData) -> Self {
        let (positions, radii, count) = data.spheres().vertices();
        let (indices, index_count, mode) = data.indices();
        Self {
            vertices: SphereVertices::packed(positions, radii, count),
            indices,
            index_values: Some(data.index_values()),
            index_count,
            mode,
            end_caps: LinearSweptSpheresEndCaps::Chained,
            flags: AccelerationStructureGeometryFlags::empty(),
        }
    }

    /// Returns a copy with the end caps `end_caps`.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`AccelerationStructureBuildInputLinearSweptSpheres`].
    #[must_use]
    pub fn with_end_caps(self, end_caps: LinearSweptSpheresEndCaps) -> Self {
        Self { end_caps, ..self }
    }

    /// Returns a copy with the flags `flags`.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`AccelerationStructureBuildInputLinearSweptSpheres`].
    #[must_use]
    pub fn with_flags(self, flags: AccelerationStructureGeometryFlags) -> Self {
        Self { flags, ..self }
    }

    /// Returns the buffers that a build of the geometry reads.
    pub(super) fn buffers(&self) -> [NonNull<IBuffer>; 3] {
        let vertices = self.vertices.buffers();
        [
            vertices.positions,
            vertices.radii,
            self.indices.as_non_null(),
        ]
    }

    pub(super) fn facts(&self) -> SweptSphereFacts {
        SweptSphereFacts {
            vertices: self.vertices.facts(),
            indices: Region::of(self.indices),
            index_values: self.index_values.map(Rc::clone),
            index_count: self.index_count,
            mode: self.mode,
            end_caps: self.end_caps,
            flags: self.flags,
        }
    }

    pub(super) fn to_raw(
        self,
        operation: Operation,
    ) -> Result<slang_rhi_sys::AccelerationStructureBuildInputLinearSweptSpheres> {
        raw_swept_spheres(
            &self.facts(),
            self.vertices.buffers(),
            self.indices.as_non_null(),
            operation,
        )
    }
}

/// The buffers of the vertices of a geometry.
#[derive(Clone, Copy, Debug)]
struct VertexBuffers {
    positions: NonNull<IBuffer>,
    radii: NonNull<IBuffer>,
}

/// What the checks read of the vertices of a geometry.
#[derive(Clone, Copy, Debug)]
pub(super) struct VertexFacts {
    positions: Region,
    radii: Region,
    count: u32,
    position_offset: u64,
    position_stride: u32,
    radius_offset: u64,
    radius_stride: u32,
}

/// What the checks read of a geometry of spheres.
#[derive(Clone, Copy, Debug)]
pub(super) struct SphereFacts {
    vertices: VertexFacts,
    flags: AccelerationStructureGeometryFlags,
}

/// What the checks read of a geometry of linear swept spheres.
#[derive(Clone, Debug)]
pub(super) struct SweptSphereFacts {
    vertices: VertexFacts,
    indices: Region,
    /// The values of the indices, which the crate knows only of
    /// [`LinearSweptSpheresData`].
    pub(super) index_values: Option<Rc<[u32]>>,
    index_count: u32,
    mode: LinearSweptSpheresIndexingMode,
    end_caps: LinearSweptSpheresEndCaps,
    flags: AccelerationStructureGeometryFlags,
}

/// The shape of one geometry of spheres, which an update must keep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SphereShape {
    count: u32,
    flags: AccelerationStructureGeometryFlags,
}

/// The shape of one geometry of linear swept spheres, which an update must
/// keep.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SweptSphereShape {
    vertex_count: u32,
    index_count: u32,
    index_values: Option<Rc<[u32]>>,
    mode: LinearSweptSpheresIndexingMode,
    end_caps: LinearSweptSpheresEndCaps,
    flags: AccelerationStructureGeometryFlags,
}

impl SweptSphereShape {
    pub(super) fn drop_index_values(&mut self) {
        self.index_values = None;
    }
}

/// Checks the vertices of a geometry of a build on `device`.
fn check_vertices(
    facts: &VertexFacts,
    device: NonNull<IDevice>,
    operation: Operation,
) -> Result<()> {
    if facts.count == 0 {
        return Err(Error::invalid(operation, "a geometry has no spheres"));
    }
    for (what, region, offset, stride, element) in [
        (
            "the centres of the spheres",
            &facts.positions,
            facts.position_offset,
            facts.position_stride,
            POSITION_SIZE,
        ),
        (
            "the radii of the spheres",
            &facts.radii,
            facts.radius_offset,
            facts.radius_stride,
            RADIUS_SIZE,
        ),
    ] {
        check_input_buffer(region, device, &format!("the buffer of {what}"), operation)?;
        check_layout(offset, stride, element, 4, what, operation)?;
        check_span(
            offset,
            facts.count,
            stride,
            element,
            region.size,
            what,
            operation,
        )?;
    }
    Ok(())
}

/// Checks a geometry of spheres of a build on `device` and returns its shape.
pub(super) fn check_spheres(
    facts: &SphereFacts,
    device: NonNull<IDevice>,
    operation: Operation,
) -> Result<SphereShape> {
    check_geometry_flags(facts.flags, operation)?;
    check_vertices(&facts.vertices, device, operation)?;
    Ok(SphereShape {
        count: facts.vertices.count,
        flags: facts.flags,
    })
}

/// Checks a geometry of linear swept spheres of a build on `device` and
/// returns its shape.
pub(super) fn check_swept_spheres(
    facts: &SweptSphereFacts,
    device: NonNull<IDevice>,
    operation: Operation,
) -> Result<SweptSphereShape> {
    check_geometry_flags(facts.flags, operation)?;
    check_vertices(&facts.vertices, device, operation)?;
    if facts.index_count == 0 {
        return Err(Error::invalid(
            operation,
            "a geometry of linear swept spheres has no indices",
        ));
    }
    if facts.mode == LinearSweptSpheresIndexingMode::List && !facts.index_count.is_multiple_of(2) {
        return Err(Error::invalid(
            operation,
            format!(
                "the index count {} of a list of linear swept spheres is not a multiple of 2",
                facts.index_count
            ),
        ));
    }
    check_input_buffer(&facts.indices, device, "the index buffer", operation)?;
    check_span(
        0,
        facts.index_count,
        INDEX_SIZE,
        INDEX_SIZE,
        facts.indices.size,
        "the indices",
        operation,
    )?;
    Ok(SweptSphereShape {
        vertex_count: facts.vertices.count,
        index_count: facts.index_count,
        index_values: facts.index_values.clone(),
        mode: facts.mode,
        end_caps: facts.end_caps,
        flags: facts.flags,
    })
}

/// Checks that a device of the type `device_type` takes the indexing mode and
/// the end caps of a geometry, because OptiX takes only one of each.
pub(super) fn check_swept_sphere_form(
    facts: &SweptSphereFacts,
    device_type: DeviceType,
    operation: Operation,
) -> Result<()> {
    if device_type != DeviceType::Cuda {
        return Ok(());
    }
    if facts.mode != LinearSweptSpheresIndexingMode::Successive {
        return Err(Error::unsupported(
            operation,
            "OptiX takes linear swept spheres only in the indexing mode Successive",
        ));
    }
    if facts.end_caps != LinearSweptSpheresEndCaps::Chained {
        return Err(Error::unsupported(
            operation,
            "OptiX takes linear swept spheres only with the end caps Chained",
        ));
    }
    Ok(())
}

/// Converts a checked geometry of spheres in `buffers` to the raw input of
/// slang-rhi.
fn raw_spheres(
    facts: &SphereFacts,
    buffers: VertexBuffers,
    operation: Operation,
) -> Result<slang_rhi_sys::AccelerationStructureBuildInputSpheres> {
    let vertices = &facts.vertices;
    let mut raw = slang_rhi_sys::AccelerationStructureBuildInputSpheres {
        vertexBufferCount: 1,
        vertexCount: vertices.count,
        vertexPositionFormat: slang_rhi_sys::Format::RGB32Float,
        vertexPositionStride: vertices.position_stride,
        vertexRadiusFormat: slang_rhi_sys::Format::R32Float,
        vertexRadiusStride: vertices.radius_stride,
        flags: facts.flags.to_raw(),
        ..slang_rhi_sys::AccelerationStructureBuildInputSpheres::default()
    };
    raw.vertexPositionBuffers[0] =
        buffer_at(buffers.positions, vertices.position_offset, operation)?;
    raw.vertexRadiusBuffers[0] = buffer_at(buffers.radii, vertices.radius_offset, operation)?;
    Ok(raw)
}

/// Converts a checked geometry of linear swept spheres in `buffers` with the
/// index buffer `indices` to the raw input of slang-rhi.
fn raw_swept_spheres(
    facts: &SweptSphereFacts,
    buffers: VertexBuffers,
    indices: NonNull<IBuffer>,
    operation: Operation,
) -> Result<slang_rhi_sys::AccelerationStructureBuildInputLinearSweptSpheres> {
    let vertices = &facts.vertices;
    let mut raw = slang_rhi_sys::AccelerationStructureBuildInputLinearSweptSpheres {
        vertexBufferCount: 1,
        vertexCount: vertices.count,
        primitiveCount: facts.mode.primitive_count(facts.index_count),
        vertexPositionFormat: slang_rhi_sys::Format::RGB32Float,
        vertexPositionStride: vertices.position_stride,
        vertexRadiusFormat: slang_rhi_sys::Format::R32Float,
        vertexRadiusStride: vertices.radius_stride,
        indexBuffer: buffer_at(indices, 0, operation)?,
        indexFormat: slang_rhi_sys::IndexFormat::Uint32,
        indexCount: facts.index_count,
        indexingMode: facts.mode.to_raw(),
        endCapsMode: facts.end_caps.to_raw(),
        flags: facts.flags.to_raw(),
        ..slang_rhi_sys::AccelerationStructureBuildInputLinearSweptSpheres::default()
    };
    raw.vertexPositionBuffers[0] =
        buffer_at(buffers.positions, vertices.position_offset, operation)?;
    raw.vertexRadiusBuffers[0] = buffer_at(buffers.radii, vertices.radius_offset, operation)?;
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use std::ptr;

    use super::super::{
        AccelerationStructureBuildFlags, InputFacts, Shape, tests::check_bottom_level_build,
    };
    use super::*;
    use crate::buffer::{BufferUsage, MemoryType};
    use crate::error::ErrorKind;

    const OPERATION: Operation = Operation::BuildAccelerationStructure;

    fn device(address: usize) -> NonNull<IDevice> {
        NonNull::new(ptr::without_provenance_mut(address)).expect("non-zero")
    }

    fn buffer(address: usize) -> NonNull<IBuffer> {
        NonNull::new(ptr::without_provenance_mut(address)).expect("non-zero")
    }

    fn region(size: u64) -> Region {
        Region {
            device: device(8),
            size,
            usage: BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT,
            memory: MemoryType::DeviceLocal,
        }
    }

    /// Three spheres of 16 bytes each, whose centre follows 4 other bytes and
    /// whose radii are in a buffer of their own.
    fn vertices() -> VertexFacts {
        VertexFacts {
            positions: region(48),
            radii: region(28),
            count: 3,
            position_offset: 4,
            position_stride: 16,
            radius_offset: 8,
            radius_stride: 8,
        }
    }

    fn spheres(vertices: VertexFacts) -> SphereFacts {
        SphereFacts {
            vertices,
            flags: AccelerationStructureGeometryFlags::OPAQUE,
        }
    }

    fn swept(mode: LinearSweptSpheresIndexingMode, index_count: u32) -> SweptSphereFacts {
        SweptSphereFacts {
            vertices: vertices(),
            indices: region(16),
            index_values: None,
            index_count,
            mode,
            end_caps: LinearSweptSpheresEndCaps::Chained,
            flags: AccelerationStructureGeometryFlags::OPAQUE,
        }
    }

    fn assert_invalid(result: Result<impl std::fmt::Debug>, fragment: &str) {
        let error = result.expect_err(fragment);
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.operation(), OPERATION);
        assert!(error.to_string().contains(fragment), "{error}");
    }

    #[test]
    fn check_spheres_returns_the_shape_of_valid_spheres() {
        assert_eq!(
            check_spheres(&spheres(vertices()), device(8), OPERATION).expect("valid"),
            SphereShape {
                count: 3,
                flags: AccelerationStructureGeometryFlags::OPAQUE,
            }
        );
    }

    /// Returns vertices that break one rule each, and a part of the message.
    fn invalid_vertices() -> Vec<(VertexFacts, &'static str)> {
        fn with(change: impl FnOnce(&mut VertexFacts)) -> VertexFacts {
            let mut facts = vertices();
            change(&mut facts);
            facts
        }
        let foreign = Region {
            device: device(16),
            ..region(48)
        };
        let unused = Region {
            usage: BufferUsage::VERTEX_BUFFER,
            ..region(48)
        };
        vec![
            (with(|facts| facts.count = 0), "no spheres"),
            (
                with(|facts| facts.positions = foreign),
                "the buffer of the centres of the spheres belongs to another device",
            ),
            (
                with(|facts| facts.radii = foreign),
                "the buffer of the radii of the spheres belongs to another device",
            ),
            (
                with(|facts| facts.positions = unused),
                "the buffer of the centres of the spheres does not have the use",
            ),
            (
                with(|facts| facts.radii = unused),
                "the buffer of the radii of the spheres does not have the use",
            ),
            (
                with(|facts| facts.position_stride = 8),
                "the stride 8 of the centres of the spheres is less than the 12 bytes",
            ),
            (
                with(|facts| facts.radius_stride = 0),
                "the stride 0 of the radii of the spheres is less than the 4 bytes",
            ),
            (with(|facts| facts.position_stride = 14), "multiples of 4"),
            (with(|facts| facts.position_offset = 2), "multiples of 4"),
            (with(|facts| facts.radius_stride = 6), "multiples of 4"),
            (with(|facts| facts.radius_offset = 1), "multiples of 4"),
            (
                with(|facts| facts.positions = region(47)),
                "3 elements of the centres of the spheres",
            ),
            (
                with(|facts| facts.radii = region(27)),
                "3 elements of the radii of the spheres",
            ),
            (
                with(|facts| facts.position_offset = u64::MAX - 3),
                "3 elements of the centres of the spheres",
            ),
        ]
    }

    #[test]
    fn check_spheres_refuses_each_invalid_field() {
        for (vertices, fragment) in invalid_vertices() {
            assert_invalid(
                check_spheres(&spheres(vertices), device(8), OPERATION),
                fragment,
            );
            let facts = SweptSphereFacts {
                vertices,
                ..swept(LinearSweptSpheresIndexingMode::Successive, 2)
            };
            assert_invalid(check_swept_spheres(&facts, device(8), OPERATION), fragment);
        }
        let facts = SphereFacts {
            flags: AccelerationStructureGeometryFlags::from_bits_retain(1 << 9),
            ..spheres(vertices())
        };
        assert_invalid(
            check_spheres(&facts, device(8), OPERATION),
            "the unknown bits 0x200",
        );
    }

    #[test]
    fn check_swept_spheres_returns_a_shape_that_differs_in_each_field() {
        let valid = swept(LinearSweptSpheresIndexingMode::Successive, 2);
        let shape = |facts: &SweptSphereFacts| {
            check_swept_spheres(facts, device(8), OPERATION).expect("valid")
        };
        assert_eq!(shape(&valid), shape(&valid));
        for other in [
            SweptSphereFacts {
                vertices: VertexFacts {
                    count: 2,
                    ..vertices()
                },
                ..valid.clone()
            },
            SweptSphereFacts {
                index_count: 4,
                ..valid.clone()
            },
            SweptSphereFacts {
                mode: LinearSweptSpheresIndexingMode::List,
                ..valid.clone()
            },
            SweptSphereFacts {
                end_caps: LinearSweptSpheresEndCaps::None,
                ..valid.clone()
            },
            SweptSphereFacts {
                flags: AccelerationStructureGeometryFlags::empty(),
                ..valid.clone()
            },
            SweptSphereFacts {
                index_values: Some([0, 1].into()),
                ..valid.clone()
            },
        ] {
            assert_ne!(shape(&other), shape(&valid), "{other:?}");
        }
    }

    #[test]
    fn check_build_takes_an_update_of_swept_spheres_only_with_the_same_index_values() {
        let raw = swept(LinearSweptSpheresIndexingMode::Successive, 2);
        let with_values = |values: [u32; 2]| SweptSphereFacts {
            index_values: Some(values.into()),
            ..raw.clone()
        };
        let check = |facts: &SweptSphereFacts, source| {
            check_bottom_level_build(InputFacts::SweptSpheres(vec![facts.clone()]), source)
        };
        let data = with_values([0, 1]);
        for (source, taken, refused) in [
            (
                &data,
                vec![data.clone(), with_values([0, 1])],
                vec![with_values([1, 0]), with_values([0, 0]), raw.clone()],
            ),
            (&raw, vec![raw.clone()], vec![data.clone()]),
        ] {
            let built = check(source, None).expect("a valid build");
            for facts in &taken {
                check(facts, Some(built.clone())).expect("the same index values");
            }
            for facts in &refused {
                check(facts, None).expect("a valid build of its own");
                assert_invalid(
                    check(facts, Some(built.clone())),
                    "the index values of linear swept spheres",
                );
            }
        }
    }

    #[test]
    fn a_structure_keeps_the_index_values_of_swept_spheres_only_for_updates() {
        let shape = |index_values| {
            let facts = SweptSphereFacts {
                index_values,
                ..swept(LinearSweptSpheresIndexingMode::Successive, 2)
            };
            let shape = check_swept_spheres(&facts, device(8), OPERATION).expect("valid");
            Shape::SweptSpheres(vec![shape])
        };
        let full = shape(Some([0, 1].into()));
        assert_eq!(
            full.clone()
                .kept_after(AccelerationStructureBuildFlags::ALLOW_UPDATE),
            full
        );
        let kept = full.kept_after(AccelerationStructureBuildFlags::ALLOW_COMPACTION);
        assert_eq!(kept, shape(None));
    }

    #[test]
    fn check_swept_spheres_refuses_each_invalid_index_field() {
        let valid = swept(LinearSweptSpheresIndexingMode::Successive, 2);
        for (facts, fragment) in [
            (
                SweptSphereFacts {
                    index_count: 0,
                    ..valid.clone()
                },
                "has no indices",
            ),
            (
                swept(LinearSweptSpheresIndexingMode::List, 3),
                "the index count 3 of a list",
            ),
            (
                SweptSphereFacts {
                    index_count: 5,
                    ..valid.clone()
                },
                "5 elements of the indices",
            ),
            (
                SweptSphereFacts {
                    indices: Region {
                        device: device(16),
                        ..region(16)
                    },
                    ..valid.clone()
                },
                "the index buffer belongs to another device",
            ),
            (
                SweptSphereFacts {
                    indices: Region {
                        usage: BufferUsage::INDEX_BUFFER,
                        ..region(16)
                    },
                    ..valid.clone()
                },
                "the index buffer does not have the use",
            ),
            (
                SweptSphereFacts {
                    flags: AccelerationStructureGeometryFlags::from_bits_retain(1 << 9),
                    ..valid.clone()
                },
                "the unknown bits 0x200",
            ),
        ] {
            assert_invalid(check_swept_spheres(&facts, device(8), OPERATION), fragment);
        }
    }

    #[test]
    fn optix_takes_only_successive_indices_and_chained_end_caps() {
        let taken = swept(LinearSweptSpheresIndexingMode::Successive, 2);
        let list = swept(LinearSweptSpheresIndexingMode::List, 2);
        let open = SweptSphereFacts {
            end_caps: LinearSweptSpheresEndCaps::None,
            ..taken.clone()
        };
        check_swept_sphere_form(&taken, DeviceType::Cuda, OPERATION).expect("OptiX takes it");
        for (facts, fragment) in [(&list, "Successive"), (&open, "Chained")] {
            check_swept_sphere_form(facts, DeviceType::Vulkan, OPERATION)
                .expect("Vulkan takes every form");
            let error = check_swept_sphere_form(facts, DeviceType::Cuda, OPERATION)
                .expect_err("OptiX does not take it");
            assert_eq!(error.kind(), ErrorKind::Unsupported);
            assert!(error.to_string().contains(fragment), "{error}");
        }
    }

    fn vertex_buffers() -> VertexBuffers {
        VertexBuffers {
            positions: buffer(32),
            radii: buffer(64),
        }
    }

    #[test]
    fn raw_spheres_hold_each_field_and_no_index_buffer() {
        let raw = raw_spheres(&spheres(vertices()), vertex_buffers(), OPERATION).expect("fits");
        assert_eq!((raw.vertexBufferCount, raw.vertexCount), (1, 3));
        assert_eq!(raw.vertexPositionBuffers[0].buffer, buffer(32).as_ptr());
        assert_eq!(raw.vertexPositionBuffers[0].offset, 4);
        assert_eq!(raw.vertexPositionFormat, slang_rhi_sys::Format::RGB32Float);
        assert_eq!(raw.vertexPositionStride, 16);
        assert_eq!(raw.vertexRadiusBuffers[0].buffer, buffer(64).as_ptr());
        assert_eq!(raw.vertexRadiusBuffers[0].offset, 8);
        assert_eq!(raw.vertexRadiusFormat, slang_rhi_sys::Format::R32Float);
        assert_eq!(raw.vertexRadiusStride, 8);
        assert!(raw.indexBuffer.buffer.is_null());
        assert_eq!(raw.indexCount, 0);
        assert_eq!(
            raw.flags,
            slang_rhi_sys::AccelerationStructureGeometryFlags::Opaque
        );
    }

    #[test]
    fn raw_swept_spheres_hold_each_field_and_the_primitive_count_of_the_mode() {
        for (mode, raw_mode, primitives) in [
            (
                LinearSweptSpheresIndexingMode::List,
                slang_rhi_sys::LinearSweptSpheresIndexingMode::List,
                2,
            ),
            (
                LinearSweptSpheresIndexingMode::Successive,
                slang_rhi_sys::LinearSweptSpheresIndexingMode::Successive,
                4,
            ),
        ] {
            for (end_caps, raw_end_caps) in [
                (
                    LinearSweptSpheresEndCaps::None,
                    slang_rhi_sys::LinearSweptSpheresEndCapsMode::None,
                ),
                (
                    LinearSweptSpheresEndCaps::Chained,
                    slang_rhi_sys::LinearSweptSpheresEndCapsMode::Chained,
                ),
            ] {
                let facts = SweptSphereFacts {
                    end_caps,
                    ..swept(mode, 4)
                };
                let raw = raw_swept_spheres(&facts, vertex_buffers(), buffer(96), OPERATION)
                    .expect("fits");
                assert_eq!((raw.vertexBufferCount, raw.vertexCount), (1, 3));
                assert_eq!(raw.primitiveCount, primitives);
                assert_eq!(raw.vertexPositionBuffers[0].buffer, buffer(32).as_ptr());
                assert_eq!(raw.vertexPositionBuffers[0].offset, 4);
                assert_eq!(raw.vertexPositionFormat, slang_rhi_sys::Format::RGB32Float);
                assert_eq!(raw.vertexPositionStride, 16);
                assert_eq!(raw.vertexRadiusBuffers[0].buffer, buffer(64).as_ptr());
                assert_eq!(raw.vertexRadiusBuffers[0].offset, 8);
                assert_eq!(raw.vertexRadiusFormat, slang_rhi_sys::Format::R32Float);
                assert_eq!(raw.vertexRadiusStride, 8);
                assert_eq!(raw.indexBuffer.buffer, buffer(96).as_ptr());
                assert_eq!(raw.indexBuffer.offset, 0);
                assert_eq!(raw.indexFormat, slang_rhi_sys::IndexFormat::Uint32);
                assert_eq!(raw.indexCount, 4);
                assert_eq!(raw.indexingMode, raw_mode);
                assert_eq!(raw.endCapsMode, raw_end_caps);
                assert_eq!(
                    raw.flags,
                    slang_rhi_sys::AccelerationStructureGeometryFlags::Opaque
                );
            }
        }
    }
}
