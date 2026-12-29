mod micromap;
mod micromap_data;
mod sphere_data;
mod spheres;
mod upload;

use std::cell::RefCell;
use std::collections::HashMap;
use std::mem;
use std::ops::Range;
use std::ptr::{self, NonNull};
use std::rc::{Rc, Weak};
use std::slice;

use slang_rhi_sys::{
    AccelerationStructureBuildInput, AccelerationStructureBuildInput_anon0,
    AccelerationStructureBuildInputInstances, AccelerationStructureBuildInputType,
    AccelerationStructureHandle, AccelerationStructureInstanceDescOptix,
    AccelerationStructureQueryDesc, BufferOffsetPair, IAccelerationStructure, IBuffer,
    ICommandEncoder, IDevice, IQueryPool, QueryType,
};

use crate::buffer::{Buffer, BufferDesc, BufferUsage, MemoryType, Region, check_region};
use crate::buffer_handles::HandleEvents;
use crate::command::CommandEncoder;
use crate::device::{Device, DeviceInfo, DeviceType};
use crate::error::{self, Error, Operation, Result, check_device, check_feature};
use crate::geometry_feature::GeometryFeature;
use crate::guard;
use crate::owned::Owned;
use crate::query::{create_pool, is_resolved, read_results};
use crate::ray_tracing::RayTracingPipelineFlags;
use crate::resource_table::Attachments;

use self::micromap::{LinkFacts, LinkShape, MicromapBuild, RawLinks, check_link, check_link_form};
use self::spheres::{
    SphereFacts, SphereShape, SweptSphereFacts, SweptSphereShape, check_spheres,
    check_swept_sphere_form, check_swept_spheres,
};

pub use self::micromap::{
    Micromap, MicromapBuildDesc, MicromapBuildFlags, MicromapSizes, MicromapTriangle,
    MicromapUsage, OpacityMicromapFormat, OpacityMicromapLink, OpacityMicromapSpecialIndex,
};
pub use self::micromap_data::{
    MicromapData, MicromapEntry, OpacityMicromapIndex, OpacityMicromapLinkData,
};
pub use self::sphere_data::{LinearSweptSpheresData, SphereData};
pub use self::spheres::{
    AccelerationStructureBuildInputLinearSweptSpheres, AccelerationStructureBuildInputSpheres,
    LinearSweptSpheresEndCaps, LinearSweptSpheresIndexingMode, SphereVertices,
};

/// The size in bytes of one vertex that a build reads, three `f32` values.
const VERTEX_SIZE: u32 = 12;
/// The size in bytes of one axis-aligned box that a build reads, six `f32`
/// values.
const AABB_SIZE: u32 = 24;
/// The size in bytes of one index that a build reads, a `u32`.
const INDEX_SIZE: u32 = 4;
/// The bound of the identifier and of the offset of the hit group of an
/// instance, each of which the record of Vulkan and Direct3D 12 holds in 24
/// bits.
const INSTANCE_FIELD_LIMIT: u32 = 1 << 24;

/// The kind of an acceleration structure.
///
/// A bottom-level structure holds geometry, triangles, axis-aligned boxes,
/// spheres, or linear swept spheres, and a top-level structure holds instances
/// of bottom-level structures, which a ray query or a ray tracing pipeline
/// traces rays against.
///
/// The enumeration is non-exhaustive, so a later version can add kinds, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of
/// [`CommandEncoder::build_acceleration_structure`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AccelerationStructureKind {
    /// A structure of triangles, axis-aligned boxes, spheres, or linear swept
    /// spheres.
    BottomLevel,
    /// A structure of instances of bottom-level structures.
    TopLevel,
}

impl AccelerationStructureKind {
    fn to_raw(self) -> slang_rhi_sys::AccelerationStructureKind {
        match self {
            Self::BottomLevel => slang_rhi_sys::AccelerationStructureKind::BottomLevel,
            Self::TopLevel => slang_rhi_sys::AccelerationStructureKind::TopLevel,
        }
    }
}

bitflags::bitflags! {
    /// The options of a build of an acceleration structure, which a caller
    /// combines with `|`.
    ///
    /// A structure that a later build updates needs
    /// [`AccelerationStructureBuildFlags::ALLOW_UPDATE`] in its build, and one
    /// that a copy compacts needs
    /// [`AccelerationStructureBuildFlags::ALLOW_COMPACTION`].
    /// [`AccelerationStructureBuildFlags::PREFER_FAST_TRACE`] and
    /// [`AccelerationStructureBuildFlags::PREFER_FAST_BUILD`] exclude each
    /// other, because Vulkan forbids the pair.
    ///
    /// On a CUDA device, every ray misses a structure of linear swept spheres
    /// that was built with
    /// [`AccelerationStructureBuildFlags::PREFER_FAST_BUILD`], without an
    /// error. Build it with
    /// [`AccelerationStructureBuildFlags::PREFER_FAST_TRACE`] or without a
    /// preference. Other flags on linear swept spheres, and any flag on
    /// spheres, may also lead to a wrong trace there. slang-rhi creates the
    /// built-in intersection of both without build flags, which may be the
    /// cause. The crate does not refuse the flags.
    ///
    /// # Examples
    ///
    /// ```
    /// use slang_rhi::AccelerationStructureBuildFlags;
    ///
    /// let flags = AccelerationStructureBuildFlags::ALLOW_UPDATE
    ///     | AccelerationStructureBuildFlags::PREFER_FAST_TRACE;
    /// assert!(flags.contains(AccelerationStructureBuildFlags::ALLOW_UPDATE));
    /// ```
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct AccelerationStructureBuildFlags: u32 {
        /// A later build may update the structure.
        const ALLOW_UPDATE = 1;
        /// A later copy may compact the structure.
        const ALLOW_COMPACTION = 1 << 1;
        /// The build favours the speed of a trace over the speed of the
        /// build.
        const PREFER_FAST_TRACE = 1 << 2;
        /// The build favours its own speed over the speed of a trace.
        const PREFER_FAST_BUILD = 1 << 3;
        /// The build favours a small structure.
        const MINIMIZE_MEMORY = 1 << 4;
    }
}

impl AccelerationStructureBuildFlags {
    fn to_raw(self) -> slang_rhi_sys::AccelerationStructureBuildFlags {
        slang_rhi_sys::AccelerationStructureBuildFlags(self.bits().cast_signed())
    }
}

bitflags::bitflags! {
    /// The options of one geometry of a bottom-level acceleration structure,
    /// which a caller combines with `|`.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct AccelerationStructureGeometryFlags: u32 {
        /// The geometry is opaque, so no any-hit shader runs for it.
        const OPAQUE = 1;
        /// An any-hit shader runs at most once for each primitive of the
        /// geometry and ray.
        const NO_DUPLICATE_ANY_HIT_INVOCATION = 1 << 1;
    }
}

impl AccelerationStructureGeometryFlags {
    fn to_raw(self) -> slang_rhi_sys::AccelerationStructureGeometryFlags {
        slang_rhi_sys::AccelerationStructureGeometryFlags(self.bits().cast_signed())
    }
}

bitflags::bitflags! {
    /// The options of one instance of a top-level acceleration structure,
    /// which a caller combines with `|`.
    ///
    /// # Examples
    ///
    /// See the example of [`AccelerationStructureInstanceDesc`].
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct AccelerationStructureInstanceFlags: u32 {
        /// The triangles of the instance are not culled by their facing.
        const TRIANGLE_FACING_CULL_DISABLE = 1;
        /// Counter-clockwise triangles of the instance face the front.
        const TRIANGLE_FRONT_COUNTER_CLOCKWISE = 1 << 1;
        /// Every geometry of the instance counts as opaque. It does not go
        /// together with [`AccelerationStructureInstanceFlags::NO_OPAQUE`].
        const FORCE_OPAQUE = 1 << 2;
        /// No geometry of the instance counts as opaque.
        const NO_OPAQUE = 1 << 3;
        /// Each unknown state of an opacity micromap counts as the opaque or
        /// the transparent state that it is close to. The device needs
        /// [`DeviceInfo::opacity_micromaps`].
        const FORCE_OPACITY_MICROMAP_2_STATE = 1 << 4;
    }
}

/// The mode of a copy of an acceleration structure.
///
/// The enumeration is non-exhaustive, so a later version can add modes, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`CompactedSizeQuery`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AccelerationStructureCopyMode {
    /// The copy holds the same contents in a structure at least as large as
    /// the source.
    ///
    /// On CUDA, slang-rhi makes this copy with the call of OptiX that
    /// compacts, so build the source with
    /// [`AccelerationStructureBuildFlags::ALLOW_COMPACTION`] there. Without
    /// the flag, every ray misses the copy, and the crate does not refuse it.
    Clone,
    /// The copy holds the contents of the source in the compacted size that a
    /// [`CompactedSizeQuery`] reported for it.
    Compact,
}

impl AccelerationStructureCopyMode {
    fn to_raw(self) -> slang_rhi_sys::AccelerationStructureCopyMode {
        match self {
            Self::Clone => slang_rhi_sys::AccelerationStructureCopyMode::Clone,
            Self::Compact => slang_rhi_sys::AccelerationStructureCopyMode::Compact,
        }
    }
}

/// The sizes in bytes that a build of an acceleration structure needs, which
/// [`Device::acceleration_structure_sizes`] returns.
///
/// # Examples
///
/// See the example of
/// [`CommandEncoder::build_acceleration_structure`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AccelerationStructureSizes {
    structure: u64,
    build_scratch: u64,
    update_scratch: u64,
}

impl AccelerationStructureSizes {
    /// Returns the size of the structure, the smallest size of a structure
    /// that the build may write.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    #[must_use]
    pub fn acceleration_structure_size(&self) -> u64 {
        self.structure
    }

    /// Returns the size of the scratch buffer of a build.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    #[must_use]
    pub fn scratch_size(&self) -> u64 {
        self.build_scratch
    }

    /// Returns the size of the scratch buffer of an update.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    #[must_use]
    pub fn update_scratch_size(&self) -> u64 {
        self.update_scratch
    }
}

/// The shape of one geometry of triangles, which an update must keep.
///
/// The shape keeps the micromap of the geometry alive for as long as a
/// structure has contents of the shape.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TriangleShape {
    vertex_count: u32,
    index_count: Option<u32>,
    flags: AccelerationStructureGeometryFlags,
    micromap: Option<LinkShape>,
}

/// The shape of one geometry of boxes, which an update must keep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AabbShape {
    count: u32,
    flags: AccelerationStructureGeometryFlags,
}

/// The shape of the inputs of a build, which an update must keep.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Shape {
    Triangles(Vec<TriangleShape>),
    Aabbs(Vec<AabbShape>),
    Spheres(Vec<SphereShape>),
    SweptSpheres(Vec<SweptSphereShape>),
    Instances(u32),
}

impl Shape {
    fn kind(&self) -> AccelerationStructureKind {
        match self {
            Self::Triangles(_) | Self::Aabbs(_) | Self::Spheres(_) | Self::SweptSpheres(_) => {
                AccelerationStructureKind::BottomLevel
            }
            Self::Instances(_) => AccelerationStructureKind::TopLevel,
        }
    }

    /// Returns the shape that a structure keeps after a build with `flags`.
    ///
    /// Only an update compares the values of the indices, so the shape drops
    /// them when the structure does not allow one.
    fn kept_after(mut self, flags: AccelerationStructureBuildFlags) -> Self {
        if flags.contains(AccelerationStructureBuildFlags::ALLOW_UPDATE) {
            return self;
        }
        match &mut self {
            Self::Triangles(geometries) => geometries
                .iter_mut()
                .filter_map(|geometry| geometry.micromap.as_mut())
                .for_each(LinkShape::drop_index_values),
            Self::SweptSpheres(geometries) => geometries
                .iter_mut()
                .for_each(SweptSphereShape::drop_index_values),
            Self::Aabbs(_) | Self::Spheres(_) | Self::Instances(_) => {}
        }
        self
    }

    /// Returns the flags that a ray tracing pipeline needs to trace contents
    /// of the shape, without those that the bottom-level structures of its
    /// instances need.
    ///
    /// This is the one place that states the need of each kind of contents.
    fn needed_flags(&self) -> RayTracingPipelineFlags {
        match self {
            Self::Triangles(geometries)
                if geometries
                    .iter()
                    .any(|geometry| geometry.micromap.is_some()) =>
            {
                RayTracingPipelineFlags::OPACITY_MICROMAPS
            }
            Self::Spheres(_) => RayTracingPipelineFlags::SPHERES,
            Self::SweptSpheres(_) => RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES,
            Self::Triangles(_) | Self::Aabbs(_) | Self::Instances(_) => {
                RayTracingPipelineFlags::empty()
            }
        }
    }
}

/// The shape and the flags of the last build of a structure, and the handles
/// of its instances where the instance records hold them.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Built {
    shape: Shape,
    flags: AccelerationStructureBuildFlags,
    handles: InstanceHandles,
    /// The flags that [`Shape::needed_flags`] returns for the shape, which
    /// each submission that traces the structure reads.
    needed_flags: RayTracingPipelineFlags,
}

impl Built {
    fn new(shape: Shape, flags: AccelerationStructureBuildFlags, handles: InstanceHandles) -> Self {
        Self {
            needed_flags: shape.needed_flags(),
            shape,
            flags,
            handles,
        }
    }
}

/// The handle that an instance record of OptiX holds: the state of the
/// structure that the instance names, and the count of handles of that
/// structure when the record was written.
///
/// The state is compared and never read. Whoever compares two handles keeps
/// both structures alive, so no two of them share an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InstanceHandle {
    state: *const RefCell<StructureState>,
    count: u64,
}

/// The handles of the instances of an instance buffer in their order, or
/// `None` when its records hold no handles. A build may read only the first
/// of them.
type InstanceHandles = Option<Rc<[InstanceHandle]>>;

/// The state that the clones of one acceleration structure share.
///
/// It records whether a submitted command buffer has built the structure,
/// with the shape and flags of that build, a count of the submitted builds
/// and copies, the compacted size that a query reported for the last of
/// them, and the bottom-level structures that the contents of a top-level
/// structure name.
#[derive(Debug, Default)]
struct StructureState {
    built: Option<Rc<Built>>,
    generation: u64,
    /// The number of builds and copies after which OptiX may have given the
    /// structure another handle, which are all but the updates in place.
    handle: u64,
    compacted_size: Option<u64>,
    bottom_levels: Vec<BottomLevel>,
}

type SharedState = Rc<RefCell<StructureState>>;

/// A bottom-level structure that the contents of a top-level structure name,
/// with its count of builds and copies when the build or the update that
/// wrote these contents ran.
///
/// The top-level structure is stale once the bottom-level structure has
/// another count, because its contents hold bounds that the build computed
/// from the earlier contents of the bottom-level structure.
#[derive(Clone, Debug)]
struct BottomLevel {
    structure: Retained,
    generation: u64,
}

/// A bottom-level structure that an instance names.
///
/// An instance record of OptiX holds the handle of the structure, which every
/// build and every copy returns anew, so `handle` holds the count of handles
/// of the structure when the record was written. A record of Vulkan and
/// Direct3D 12 holds the address of the structure, which never changes, and
/// has no count.
#[derive(Clone, Debug)]
struct Named {
    structure: Retained,
    handle: Option<u64>,
}

/// The bottom-level structures that a build or a copy gives its destination.
#[derive(Clone, Debug)]
enum BottomLevels {
    /// Those that the instances of a build name, whose contents the build
    /// reads when it runs.
    Read(Vec<Named>),
    /// Those of the source of a copy, whose contents a build read earlier.
    Copied(Vec<BottomLevel>),
}

impl BottomLevels {
    /// Returns the structures with the count of builds and copies that the
    /// destination records for each, where `generation` returns the count of
    /// a structure when the command runs.
    fn resolve(self, generation: impl Fn(&SharedState) -> u64) -> Vec<BottomLevel> {
        match self {
            Self::Read(structures) => structures
                .into_iter()
                .map(|Named { structure, .. }| BottomLevel {
                    generation: generation(&structure.state),
                    structure,
                })
                .collect(),
            Self::Copied(bottom_levels) => bottom_levels,
        }
    }
}

/// The structure whose last build a query of a compacted size measures, with
/// the count of builds and copies of the structure at that build.
#[derive(Clone, Debug)]
struct QueryTarget {
    state: Weak<RefCell<StructureState>>,
    generation: u64,
}

type SharedTarget = Rc<RefCell<Option<QueryTarget>>>;

/// The state of the source of an update or a copy, with its count of builds
/// and copies when the command was recorded.
///
/// The checks of the command and the state that it gives its destination
/// describe the contents of the source at that count only.
#[derive(Debug)]
struct SourceRead {
    state: SharedState,
    generation: u64,
}

impl SourceRead {
    fn of(state: &SharedState) -> Self {
        Self {
            state: Rc::clone(state),
            generation: state.borrow().generation,
        }
    }
}

/// A change of the state of a structure that a build or a copy records and
/// that a submission applies, with the source that the command reads.
#[derive(Debug)]
struct StateUpdate {
    state: SharedState,
    built: Built,
    bottom_levels: BottomLevels,
    query: Option<SharedTarget>,
    source: Option<SourceRead>,
}

impl StateUpdate {
    /// Returns how many handles the command may give its structure: none for
    /// an update in place, which refits the structure that the handle names,
    /// and one for every other command.
    fn new_handles(&self) -> u64 {
        let in_place = self
            .source
            .as_ref()
            .is_some_and(|source| Rc::ptr_eq(&source.state, &self.state));
        u64::from(!in_place)
    }

    fn apply(self) {
        let new_handles = self.new_handles();
        let Self {
            state,
            built,
            bottom_levels,
            query,
            source: _,
        } = self;
        let bottom_levels = bottom_levels.resolve(|state| state.borrow().generation);
        let (generation, replaced) = {
            let mut current = state.borrow_mut();
            current.generation = current.generation.wrapping_add(1);
            current.handle = current.handle.wrapping_add(new_handles);
            current.compacted_size = None;
            let replaced = (
                current.built.replace(Rc::new(built)),
                mem::replace(&mut current.bottom_levels, bottom_levels),
            );
            (current.generation, replaced)
        };
        drop(replaced);
        if let Some(query) = query {
            *query.borrow_mut() = Some(QueryTarget {
                state: Rc::downgrade(&state),
                generation,
            });
        }
    }
}

/// An acceleration structure and its state, which keep the structure and the
/// bottom-level structures that it names alive.
///
/// A command encoder keeps one for each structure that a shader object of one
/// of its passes binds, until the queue has received the command buffer. An
/// instance buffer and the state of a top-level structure keep one for each
/// bottom-level structure that they name.
#[derive(Clone, Debug)]
pub(crate) struct Retained {
    structure: Owned<IAccelerationStructure>,
    state: SharedState,
}

/// The state of one structure, for the tests of other modules, which records
/// how many submitted builds or copies changed it.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct StateProbe(SharedState);

#[cfg(test)]
impl StateProbe {
    /// Returns a recording of one build of the structure.
    pub(crate) fn recording(&self) -> Recording {
        self.build_with(RayTracingPipelineFlags::empty(), &[])
    }

    /// Returns a recording of one build of the structure, whose contents need
    /// at most the one pipeline flag `needed_flag` themselves, which is not
    /// that of micromaps, and name `structures`.
    pub(crate) fn build_with(
        &self,
        needed_flag: RayTracingPipelineFlags,
        structures: &[Retained],
    ) -> Recording {
        let shape = [
            Shape::Instances(1),
            Shape::Spheres(Vec::new()),
            Shape::SweptSpheres(Vec::new()),
        ]
        .into_iter()
        .find(|shape| shape.needed_flags() == needed_flag)
        .expect("a kind of contents needs the flag");
        self.recording_from(None, shape, structures)
    }

    /// Returns a recording of one update of the structure in place, which
    /// reads its contents.
    pub(crate) fn update_in_place(&self) -> Recording {
        self.recording_from(Some(SourceRead::of(&self.0)), Shape::Instances(1), &[])
    }

    /// Returns `structure` with the state of the probe.
    pub(crate) fn retained(&self, structure: Owned<IAccelerationStructure>) -> Retained {
        Retained {
            structure,
            state: Rc::clone(&self.0),
        }
    }

    fn recording_from(
        &self,
        source: Option<SourceRead>,
        shape: Shape,
        structures: &[Retained],
    ) -> Recording {
        let mut recording = Recording::default();
        recording.record(
            NonNull::dangling(),
            StateUpdate {
                state: Rc::clone(&self.0),
                built: Built::new(shape, AccelerationStructureBuildFlags::empty(), None),
                bottom_levels: BottomLevels::Read(
                    structures
                        .iter()
                        .map(|structure| RecordLayout::Standard.named(structure.clone()))
                        .collect(),
                ),
                query: None,
                source,
            },
        );
        recording
    }

    /// Returns the number of submitted builds and copies of the structure,
    /// or `None` while none has built it.
    pub(crate) fn generation(&self) -> Option<u64> {
        let state = self.0.borrow();
        state.built.as_ref().map(|_| state.generation)
    }
}

#[cfg(test)]
impl Retained {
    /// Returns the address of the structure.
    pub(crate) fn address(&self) -> usize {
        self.structure.as_non_null().addr().get()
    }

    /// Keeps `structure` with a state of its own that names nothing.
    pub(crate) fn of(structure: Owned<IAccelerationStructure>) -> Self {
        Self {
            structure,
            state: SharedState::default(),
        }
    }
}

/// A structure that a shader object binds, or that is an entry of a resource
/// table attached to a pass, with the number of structures that the command
/// encoder wrote before the binding, and the flags of the ray tracing pipeline
/// that it is bound for, or `None` for a ray query, which needs no flags on
/// Vulkan.
#[derive(Debug)]
struct Binding {
    written: usize,
    structure: Retained,
    pipeline_flags: Option<RayTracingPipelineFlags>,
    /// Whether the pipeline dispatched rays with the binding.
    traced: bool,
}

impl Binding {
    /// Returns the flags of the ray tracing pipeline that dispatched rays
    /// with the binding, or `None` when none did.
    fn traced_flags(&self) -> Option<RayTracingPipelineFlags> {
        self.pipeline_flags.filter(|_| self.traced)
    }
}

/// What a command encoder records about acceleration structures: the
/// structures and micromaps that its builds and copies write, the changes of
/// state that a submission of its command buffer applies, and the structures
/// that its shader objects bind. It also keeps the buffers whose addresses the
/// shader objects hold, because slang-rhi keeps no reference to such a buffer,
/// and the entries of the resource tables that the encoder holds.
#[derive(Debug, Default)]
pub(crate) struct Recording {
    written: Vec<NonNull<IAccelerationStructure>>,
    updates: Vec<StateUpdate>,
    micromaps: Vec<MicromapBuild>,
    retained: Vec<Binding>,
    /// The places in `retained` of the entries of the attached resource tables
    /// that the last pass can reach.
    entries: Range<usize>,
    addressed: Vec<Owned<IBuffer>>,
    attachments: Attachments,
    handles: HandleEvents,
}

impl Recording {
    /// Returns the writes of buffers and the binds of buffers with handles.
    pub(crate) fn handles(&self) -> &HandleEvents {
        &self.handles
    }

    pub(crate) fn handles_mut(&mut self) -> &mut HandleEvents {
        &mut self.handles
    }

    pub(crate) fn attachments(&self) -> &Attachments {
        &self.attachments
    }

    pub(crate) fn attachments_mut(&mut self) -> &mut Attachments {
        &mut self.attachments
    }

    /// Checks that no earlier command of the recording writes `structure`, an
    /// entry of an attached resource table, or a bottom-level structure that it
    /// names, for the pass that `operation` begins.
    pub(crate) fn check_entry(&self, structure: &Retained, operation: Operation) -> Result<()> {
        let what = "an acceleration structure of an attached resource table";
        check_not_written(self, structure.structure.as_non_null(), what, operation)?;
        for bottom_level in &structure.state.borrow().bottom_levels {
            let raw = bottom_level.structure.structure.as_non_null();
            check_not_written(
                self,
                raw,
                "a bottom-level structure that an acceleration structure of an attached resource table names",
                operation,
            )?;
        }
        Ok(())
    }

    pub(crate) fn retain_buffer(&mut self, buffer: Owned<IBuffer>) {
        self.addressed.push(buffer);
    }

    /// Keeps the structure `structure`, which a shader object binds for a ray
    /// tracing pipeline of the flags `pipeline_flags`, or for ray queries when
    /// it is `None`.
    pub(crate) fn retain(
        &mut self,
        structure: Retained,
        pipeline_flags: Option<RayTracingPipelineFlags>,
    ) {
        self.retained.push(Binding {
            written: self.written.len(),
            structure,
            pipeline_flags,
            traced: false,
        });
    }

    /// Keeps `structures`, the entries of the attached resource tables, for the
    /// pass that begins.
    pub(crate) fn retain_entries<'s>(&mut self, structures: impl Iterator<Item = &'s Retained>) {
        let first = self.bindings();
        for structure in structures {
            self.retain(structure.clone(), None);
        }
        self.entries = first..self.bindings();
    }

    /// Records that a ray tracing pipeline of the flags `flags`, whose code
    /// reaches resources through handles, dispatches rays in the last pass, so
    /// that a submission checks the flags against the contents of every entry
    /// that [`Recording::retain_entries`] kept for the pass.
    ///
    /// Each pipeline of the pass needs the flags of these contents, so an entry
    /// keeps only the flags that all of them have.
    pub(crate) fn mark_entries_traced(&mut self, flags: RayTracingPipelineFlags) {
        for entry in &mut self.retained[self.entries.clone()] {
            entry.pipeline_flags = Some(entry.traced_flags().unwrap_or(flags) & flags);
            entry.traced = true;
        }
    }

    /// Returns the count of the structures that the encoder has kept for its
    /// passes so far.
    pub(crate) fn bindings(&self) -> usize {
        self.retained.len()
    }

    /// Records that a ray tracing pipeline dispatches rays with the structures
    /// that were bound at the places `bindings`, so that a submission checks
    /// the flags of the pipeline against their contents.
    pub(crate) fn mark_traced(&mut self, bindings: Range<usize>) {
        for binding in &mut self.retained[bindings] {
            binding.traced = true;
        }
    }

    fn writes(&self, structure: NonNull<IAccelerationStructure>) -> bool {
        self.written.contains(&structure)
    }

    fn record(&mut self, destination: NonNull<IAccelerationStructure>, update: StateUpdate) {
        self.written.push(destination);
        self.updates.push(update);
    }

    fn record_micromap(&mut self, build: MicromapBuild) {
        self.micromaps.push(build);
    }

    /// Applies the changes of state in the order of their recording, after
    /// the queue has received the command buffer, and then releases the
    /// structures and buffers that the recording kept, so that slang-rhi
    /// defers their deletion past the submission.
    pub(crate) fn apply(self) {
        let Self {
            written: _,
            updates,
            micromaps,
            retained,
            entries: _,
            addressed,
            attachments,
            handles,
        } = self;
        for micromap in micromaps {
            micromap.apply();
        }
        for update in updates {
            update.apply();
        }
        handles.apply();
        drop((retained, addressed, attachments));
    }
}

/// The changes that the earlier commands of a submission make to one
/// structure: their count, and the bottom-level structures and the needed
/// pipeline flags of the contents that the last of them gives it.
#[derive(Debug, Default)]
struct Pending {
    count: u64,
    handles: u64,
    bottom_levels: Vec<BottomLevel>,
    needed_flags: RayTracingPipelineFlags,
}

/// The changes that the earlier commands of a submission make, by the state
/// of the structure that they change.
#[derive(Debug, Default)]
struct Changes(HashMap<*const RefCell<StructureState>, Pending>);

impl Changes {
    /// Returns the count of builds and copies of the structure of `state`
    /// after the earlier commands.
    fn generation(&self, state: &SharedState) -> u64 {
        let pending = self
            .0
            .get(&Rc::as_ptr(state))
            .map_or(0, |pending| pending.count);
        state.borrow().generation.wrapping_add(pending)
    }

    /// Returns the count of handles of the structure of `state` after the
    /// earlier commands.
    fn handle(&self, state: &SharedState) -> u64 {
        let pending = self
            .0
            .get(&Rc::as_ptr(state))
            .map_or(0, |pending| pending.handles);
        state.borrow().handle.wrapping_add(pending)
    }

    /// Returns whether an instance that `update` reads holds a handle that
    /// its structure may no longer have.
    fn reads_old_handle(&self, update: &StateUpdate) -> bool {
        let BottomLevels::Read(named) = &update.bottom_levels else {
            return false;
        };
        named.iter().any(|named| {
            named
                .handle
                .is_some_and(|handle| self.handle(&named.structure.state) != handle)
        })
    }

    /// Returns the bottom-level structures that the structure of `state`,
    /// whose contents before the submission are `committed`, names after the
    /// earlier commands.
    fn bottom_levels<'c>(
        &'c self,
        state: &SharedState,
        committed: &'c StructureState,
    ) -> &'c [BottomLevel] {
        self.0
            .get(&Rc::as_ptr(state))
            .map_or(&committed.bottom_levels, |pending| &pending.bottom_levels)
    }

    /// Returns the flags that a ray tracing pipeline needs to trace the
    /// contents that the structure of `state` itself has after the earlier
    /// commands.
    fn own_flags(&self, state: &SharedState) -> RayTracingPipelineFlags {
        self.0.get(&Rc::as_ptr(state)).map_or_else(
            || {
                let committed = state.borrow();
                committed
                    .built
                    .as_ref()
                    .map_or_else(RayTracingPipelineFlags::empty, |built| built.needed_flags)
            },
            |pending| pending.needed_flags,
        )
    }

    /// Returns the flags that the ray tracing pipeline which traces the
    /// structure of `bound` needs: those of its own contents and those of each
    /// bottom-level structure that it names, or no flags when no ray tracing
    /// pipeline traces it. Returns `None` for a stale structure, which names a
    /// bottom-level structure that a command changed after the build that read
    /// it.
    ///
    /// A bottom-level structure that has not changed since still has the
    /// contents that the build read, so its current flags are those that the
    /// trace needs.
    fn needed_flags(&self, bound: &Binding) -> Option<RayTracingPipelineFlags> {
        let own_flags = |state: &SharedState| {
            bound
                .traced_flags()
                .map_or_else(RayTracingPipelineFlags::empty, |_| self.own_flags(state))
        };
        let state = &bound.structure.state;
        self.bottom_levels(state, &state.borrow()).iter().try_fold(
            own_flags(state),
            |flags, bottom_level| {
                let state = &bottom_level.structure.state;
                (self.generation(state) == bottom_level.generation)
                    .then(|| flags | own_flags(state))
            },
        )
    }

    /// Adds the change that `update` makes.
    fn add(&mut self, update: &StateUpdate) {
        let bottom_levels = update
            .bottom_levels
            .clone()
            .resolve(|state| self.generation(state));
        let pending = self.0.entry(Rc::as_ptr(&update.state)).or_default();
        pending.count = pending.count.wrapping_add(1);
        pending.handles = pending.handles.wrapping_add(update.new_handles());
        pending.bottom_levels = bottom_levels;
        pending.needed_flags = update.built.needed_flags;
    }
}

/// Checks that what each command of `recordings`, the recordings of the
/// command buffers of one submission in their order, read of an acceleration
/// structure still holds when the queue runs the command.
///
/// A submission can change a structure after another command buffer has
/// recorded a command that reads it. The source of an update or a copy must
/// have the contents that it had at the recording, because the size and the
/// shape that the command was checked for, and the bottom-level structures
/// that its destination keeps, are those of these contents. A bound
/// structure may have other contents, but each bottom-level structure that
/// they name must have the contents that the build of the bound structure
/// read.
///
/// A ray tracing pipeline that dispatches rays with a bound structure must
/// also have every flag that the contents of the structure, and of the
/// bottom-level structures that it names, need.
///
/// The changes that earlier commands of the submission make count as made,
/// and those of later commands do not.
pub(crate) fn check_reads(recordings: &[Recording]) -> Result<()> {
    let operation = Operation::Submit;
    let mut changes = Changes::default();
    for recording in recordings {
        let mut bound = recording.retained.iter().peekable();
        for position in 0..=recording.updates.len() {
            while let Some(bound) = bound.next_if(|bound| bound.written == position) {
                let Some(needed_flags) = changes.needed_flags(bound) else {
                    return Err(Error::invalid(
                        operation,
                        "a top-level acceleration structure that is bound or in an attached resource table is stale, because a bottom-level structure that it names was built, updated, or copied into after the build or the update that read it, so update or rebuild the top-level structure before the trace",
                    ));
                };
                if let Some(pipeline_flags) = bound.traced_flags() {
                    check_pipeline_flags(pipeline_flags, needed_flags)?;
                }
            }
            let Some(update) = recording.updates.get(position) else {
                break;
            };
            if let Some(source) = &update.source
                && changes.generation(&source.state) != source.generation
            {
                return Err(Error::invalid(
                    operation,
                    "the source of an update or a copy of an acceleration structure was built, updated, or copied into after the command was recorded, so record the command again",
                ));
            }
            if changes.reads_old_handle(update) {
                return Err(Error::invalid(
                    operation,
                    "an instance buffer holds the handle that a bottom-level structure had before a later build of it or copy into it, so create the instance buffer again and record the build of the top-level structure again",
                ));
            }
            changes.add(update);
        }
    }
    Ok(())
}

/// Checks that a pipeline of the flags `present` has every flag of `needed`,
/// which the contents of a structure that it traces need.
fn check_pipeline_flags(
    present: RayTracingPipelineFlags,
    needed: RayTracingPipelineFlags,
) -> Result<()> {
    let missing = needed - present;
    if missing.is_empty() {
        Ok(())
    } else {
        Err(Error::invalid(
            Operation::Submit,
            format!(
                "the contents of an acceleration structure that is bound or in an attached resource table need the ray tracing pipeline flags {}, which the pipeline that traces it does not have, so create the pipeline with them",
                missing.names()
            ),
        ))
    }
}

/// What the checks read of an acceleration structure.
#[derive(Clone, Debug)]
struct StructureFacts {
    raw: NonNull<IAccelerationStructure>,
    device: NonNull<IDevice>,
    kind: AccelerationStructureKind,
    size: u64,
    built: Option<Rc<Built>>,
    compacted_size: Option<u64>,
    bottom_levels: Vec<NonNull<IAccelerationStructure>>,
}

/// An acceleration structure of a device, which a ray query or a ray tracing
/// pipeline traces rays against.
///
/// Create one with [`Device::create_acceleration_structure`] and fill it with
/// [`CommandEncoder::build_acceleration_structure`] or
/// [`CommandEncoder::copy_acceleration_structure`]. A structure counts as
/// built once a command buffer that builds or copies into it has been
/// submitted, and a structure that is not built cannot be read. A structure
/// holds its [`Device`], so the device lives at least as long as the
/// structure.
///
/// A top-level structure keeps a clone of every bottom-level structure that
/// the contents of its last build, update, or copy name, because its
/// contents name them only by their addresses on the device. So a program
/// may drop the [`InstanceBuffer`] of a build and every handle of its
/// bottom-level structures, and still trace rays against the top-level
/// structure. A structure keeps every [`Micromap`] that its contents link in
/// the same way.
///
/// A top-level structure also holds the bounds that these bottom-level
/// structures had when its last build or update ran. It is stale once one of
/// them is built, updated, or copied into after that, and so is a copy of it.
/// [`CommandQueue::submit`](crate::CommandQueue::submit) refuses a command
/// buffer that traces a stale structure, so update or build the top-level
/// structure after each change of a structure that it names.
///
/// [`CommandQueue::submit`](crate::CommandQueue::submit) also refuses a
/// command buffer in which a ray tracing pipeline traces a structure whose
/// contents, or those of a bottom-level structure that it names, need a flag
/// that the pipeline lacks, as
/// [`RayTracingPipelineFlags`](crate::RayTracingPipelineFlags) describes.
///
/// An update and a copy are recorded for the contents that their source has
/// then, so [`CommandQueue::submit`](crate::CommandQueue::submit) refuses a
/// command buffer with an update or a copy whose source was built, updated, or
/// copied into since the recording. Record the commands again in that case.
///
/// [`Clone`] returns another handle to the same structure, which adds a
/// reference to it in slang-rhi and shares its state.
///
/// A structure is neither [`Send`] nor [`Sync`], because slang-rhi documents
/// no rule for the use of its objects from several threads.
///
/// # Examples
///
/// See the example of
/// [`CommandEncoder::build_acceleration_structure`].
///
/// A structure cannot move to another thread, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::AccelerationStructure>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::AccelerationStructure>();
/// ```
#[derive(Clone, Debug)]
pub struct AccelerationStructure {
    raw: Owned<IAccelerationStructure>,
    device: Device,
    kind: AccelerationStructureKind,
    size: u64,
    flags: AccelerationStructureBuildFlags,
    state: SharedState,
}

impl AccelerationStructure {
    /// Returns the kind of the structure.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    #[must_use]
    pub fn kind(&self) -> AccelerationStructureKind {
        self.kind
    }

    /// Returns the size of the structure in bytes.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    #[must_use]
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Returns the build flags that the structure was created with.
    ///
    /// A build can have other flags, which
    /// [`AccelerationStructureBuildDesc::with_flags`] sets. The flags of the
    /// last build, and not these, decide whether the structure can be updated
    /// or compacted.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    #[must_use]
    pub fn flags(&self) -> AccelerationStructureBuildFlags {
        self.flags
    }

    pub(crate) fn as_non_null(&self) -> NonNull<IAccelerationStructure> {
        self.raw.as_non_null()
    }

    pub(crate) fn retained(&self) -> Retained {
        Retained {
            structure: self.raw.clone(),
            state: Rc::clone(&self.state),
        }
    }

    /// Checks that a shader object of the device `device`, whose command
    /// encoder holds `recording`, can bind the structure.
    pub(crate) fn check_bindable(
        &self,
        device: NonNull<IDevice>,
        recording: &Recording,
    ) -> Result<()> {
        check_bindable(&self.facts(), device, recording)
    }

    /// Checks that a resource table of the device `device` can take the
    /// structure as an entry.
    pub(crate) fn check_entry(&self, device: NonNull<IDevice>) -> Result<()> {
        check_traceable(&self.facts(), device, Operation::GetDescriptorHandle)
    }

    fn facts(&self) -> StructureFacts {
        let state = self.state.borrow();
        StructureFacts {
            raw: self.raw.as_non_null(),
            device: self.device.as_non_null(),
            kind: self.kind,
            size: self.size,
            built: state.built.clone(),
            compacted_size: state.compacted_size,
            bottom_levels: state
                .bottom_levels
                .iter()
                .map(|bottom_level| bottom_level.structure.structure.as_non_null())
                .collect(),
        }
    }

    fn handle(&self) -> u64 {
        let raw = self.raw.as_ptr();
        let mut handle = AccelerationStructureHandle { value: 0 };
        guard::call("IAccelerationStructure::getHandle", || {
            // SAFETY: `raw` is live while `self` lives, and `handle` is a live
            // out-pointer, which the wrapper function writes.
            unsafe { IAccelerationStructure::getHandle(raw, &raw mut handle) };
        });
        handle.value
    }
}

/// One geometry of triangles of a bottom-level acceleration structure.
///
/// The vertices are three `f32` values each, the x, y, and z coordinates,
/// which the build reads from a buffer with the use
/// [`BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT`]. Without indices,
/// every three vertices form a triangle. With indices, which are `u32`
/// values in a buffer with the same use, every three indices name the
/// vertices of a triangle.
///
/// A geometry can link an opacity [`Micromap`], which gives parts of each
/// triangle an opacity.
///
/// The crate does not read the indices, so an index past the vertex count of
/// the geometry reaches the device, which is not valid use of the graphics
/// API.
///
/// # Examples
///
/// See the example of
/// [`CommandEncoder::build_acceleration_structure`].
#[derive(Clone, Copy, Debug)]
pub struct AccelerationStructureBuildInputTriangles<'a> {
    vertices: &'a Buffer,
    vertex_count: u32,
    stride: u32,
    offset: u64,
    indices: Option<(&'a Buffer, u32)>,
    flags: AccelerationStructureGeometryFlags,
    micromap: Option<OpacityMicromapLink<'a>>,
}

impl<'a> AccelerationStructureBuildInputTriangles<'a> {
    /// Creates a geometry of `vertex_count` vertices at the start of
    /// `vertices`, 12 bytes apart, without indices and without flags.
    ///
    /// Without indices, `vertex_count` is a multiple of 3.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    #[must_use]
    pub fn new(vertices: &'a Buffer, vertex_count: u32) -> Self {
        Self {
            vertices,
            vertex_count,
            stride: VERTEX_SIZE,
            offset: 0,
            indices: None,
            flags: AccelerationStructureGeometryFlags::empty(),
            micromap: None,
        }
    }

    /// Returns a copy whose vertices are `stride` bytes apart, which is at
    /// least 12 and a multiple of 4.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    #[must_use]
    pub fn with_stride(self, stride: u32) -> Self {
        Self { stride, ..self }
    }

    /// Returns a copy whose first vertex starts `offset` bytes into the
    /// buffer, which is a multiple of 4.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    #[must_use]
    pub fn with_offset(self, offset: u64) -> Self {
        Self { offset, ..self }
    }

    /// Returns a copy with `index_count` indices at the start of `indices`,
    /// a multiple of 3, which make `index_count / 3` triangles.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    #[must_use]
    pub fn with_indices(self, indices: &'a Buffer, index_count: u32) -> Self {
        Self {
            indices: Some((indices, index_count)),
            ..self
        }
    }

    /// Returns a copy with the flags `flags`.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    #[must_use]
    pub fn with_flags(self, flags: AccelerationStructureGeometryFlags) -> Self {
        Self { flags, ..self }
    }

    /// Returns a copy that links an opacity micromap as `link` describes.
    ///
    /// The device needs [`DeviceInfo::opacity_micromaps`]. A ray tracing
    /// pipeline that traces the structure needs
    /// [`RayTracingPipelineFlags::OPACITY_MICROMAPS`]. A ray query on Vulkan
    /// needs no flag.
    ///
    /// # Examples
    ///
    /// See the example of [`CommandEncoder::build_micromap`].
    #[must_use]
    pub fn with_opacity_micromap(self, link: OpacityMicromapLink<'a>) -> Self {
        Self {
            micromap: Some(link),
            ..self
        }
    }
}

/// One geometry of axis-aligned boxes of a bottom-level acceleration
/// structure, for procedural primitives that an intersection shader or a ray
/// query decides the hits of.
///
/// Each box is six `f32` values, the minimum x, y, and z, then the maximum
/// x, y, and z, which the build reads from a buffer with the use
/// [`BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT`]. A box whose minimum
/// exceeds its maximum on an axis is not valid use of Vulkan, and the crate
/// does not read the boxes to check it.
///
/// # Examples
///
/// See the example of
/// [`CommandEncoder::build_acceleration_structure`].
#[derive(Clone, Copy, Debug)]
pub struct AccelerationStructureBuildInputProceduralPrimitives<'a> {
    boxes: &'a Buffer,
    count: u32,
    stride: u32,
    offset: u64,
    flags: AccelerationStructureGeometryFlags,
}

impl<'a> AccelerationStructureBuildInputProceduralPrimitives<'a> {
    /// Creates a geometry of `count` boxes at the start of `aabbs`, 24 bytes
    /// apart, without flags.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    #[must_use]
    pub fn new(aabbs: &'a Buffer, count: u32) -> Self {
        Self {
            boxes: aabbs,
            count,
            stride: AABB_SIZE,
            offset: 0,
            flags: AccelerationStructureGeometryFlags::empty(),
        }
    }

    /// Returns a copy whose boxes are `stride` bytes apart, which is at least
    /// 24 and a multiple of 8.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    #[must_use]
    pub fn with_stride(self, stride: u32) -> Self {
        Self { stride, ..self }
    }

    /// Returns a copy whose first box starts `offset` bytes into the buffer,
    /// which is a multiple of 8.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    #[must_use]
    pub fn with_offset(self, offset: u64) -> Self {
        Self { offset, ..self }
    }

    /// Returns a copy with the flags `flags`.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    #[must_use]
    pub fn with_flags(self, flags: AccelerationStructureGeometryFlags) -> Self {
        Self { flags, ..self }
    }
}

/// The inputs of one build of an acceleration structure, which are all of one
/// type.
///
/// The enumeration is non-exhaustive, so a later version can add types of
/// input, and a `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of
/// [`CommandEncoder::build_acceleration_structure`].
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum AccelerationStructureBuildInputs<'a> {
    /// Geometries of triangles, for a bottom-level structure.
    Triangles(&'a [AccelerationStructureBuildInputTriangles<'a>]),
    /// Geometries of axis-aligned boxes, for a bottom-level structure.
    ProceduralPrimitives(&'a [AccelerationStructureBuildInputProceduralPrimitives<'a>]),
    /// The first `count` instances of an instance buffer, for a top-level
    /// structure.
    Instances {
        /// The instance buffer.
        buffer: &'a InstanceBuffer,
        /// The number of instances that the build reads.
        count: u32,
    },
    /// Geometries of spheres, for a bottom-level structure on a device that
    /// [`DeviceInfo::spheres`] reports.
    Spheres(&'a [AccelerationStructureBuildInputSpheres<'a>]),
    /// Geometries of linear swept spheres, for a bottom-level structure on a
    /// device that [`DeviceInfo::linear_swept_spheres`] reports.
    LinearSweptSpheres(&'a [AccelerationStructureBuildInputLinearSweptSpheres<'a>]),
}

/// Whether a build creates the contents of its structure or updates them.
///
/// The enumeration is non-exhaustive, so a later version can add modes, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`AccelerationStructureBuildDesc::with_mode`].
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum AccelerationStructureBuildMode<'a> {
    /// The build creates the contents from its inputs.
    Build,
    /// The build updates the contents of `source`, a built structure whose
    /// build had [`AccelerationStructureBuildFlags::ALLOW_UPDATE`], with
    /// inputs of the same shape and the same flags, into the destination,
    /// which is `source` or a structure of the same kind.
    ///
    /// An update moves vertices and keeps the indices of each micromap link,
    /// which the graphics APIs let no such update change, and those of linear
    /// swept spheres, which the update rules of Vulkan fix. Build the structure
    /// again with [`AccelerationStructureBuildMode::Build`] to change an
    /// index.
    ///
    /// On Vulkan and Direct3D 12, an update may change every field of an
    /// instance, the bottom-level structure that it names included. On CUDA,
    /// each instance names the same structure as the instance at its position
    /// in `source`, and that structure was not built or copied into since the
    /// build of `source`, because OptiX lets an update change no handle. An
    /// update in place of that structure keeps its handle. Build the top-level
    /// structure again with [`AccelerationStructureBuildMode::Build`] when an
    /// instance gets another bottom-level structure there.
    ///
    /// The destination has at least the size of `source`, or the size that
    /// [`Device::acceleration_structure_sizes`] reports for the inputs when
    /// that is smaller. So a compacted copy, which is smaller than its build,
    /// can be updated in place, and into a structure of its size.
    ///
    /// On CUDA, slang-rhi ignores a source other than the destination and
    /// updates what the destination holds, so update in place there.
    ///
    /// On WARP, the software adapter of Windows, rays can miss geometry after
    /// an update of a compacted or cloned copy, or after an update into
    /// another structure, without an error. There, update in place a structure
    /// that is no copy, or build again with
    /// [`AccelerationStructureBuildMode::Build`] in a structure of the full
    /// build size. Hardware adapters are not known to be affected, but none
    /// was tested on Direct3D 12.
    Update {
        /// The structure whose contents the build updates.
        source: &'a AccelerationStructure,
    },
}

/// One build of an acceleration structure, which
/// [`CommandEncoder::build_acceleration_structure`] records.
///
/// # Examples
///
/// See the example of
/// [`CommandEncoder::build_acceleration_structure`].
#[derive(Clone, Copy, Debug)]
pub struct AccelerationStructureBuildDesc<'a> {
    destination: &'a AccelerationStructure,
    inputs: AccelerationStructureBuildInputs<'a>,
    scratch: &'a Buffer,
    flags: AccelerationStructureBuildFlags,
    mode: AccelerationStructureBuildMode<'a>,
    query: Option<&'a CompactedSizeQuery>,
}

impl<'a> AccelerationStructureBuildDesc<'a> {
    /// Creates a build of `inputs` into `destination`, with `scratch` as its
    /// scratch buffer, no flags, the mode
    /// [`AccelerationStructureBuildMode::Build`], and no query.
    ///
    /// The scratch buffer is in [`MemoryType::DeviceLocal`] memory, has the
    /// use [`BufferUsage::UNORDERED_ACCESS`], is at least as large as the
    /// scratch size of the mode that [`Device::acceleration_structure_sizes`]
    /// reports, and is not a buffer that `inputs` name, because the build
    /// overwrites it while it reads its inputs. On Vulkan, it serves no other
    /// build until the device has finished this one, as
    /// [`CommandEncoder::build_acceleration_structure`] states.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    #[must_use]
    pub fn new(
        destination: &'a AccelerationStructure,
        inputs: AccelerationStructureBuildInputs<'a>,
        scratch: &'a Buffer,
    ) -> Self {
        Self {
            destination,
            inputs,
            scratch,
            flags: AccelerationStructureBuildFlags::empty(),
            mode: AccelerationStructureBuildMode::Build,
            query: None,
        }
    }

    /// Returns a copy with the flags `flags`.
    ///
    /// These flags, and not those with which the structure was created, decide
    /// what can follow the build. A later update needs
    /// [`AccelerationStructureBuildFlags::ALLOW_UPDATE`] in this build and has
    /// the same flags as this build. A later compaction needs
    /// [`AccelerationStructureBuildFlags::ALLOW_COMPACTION`] in this build.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    #[must_use]
    pub fn with_flags(self, flags: AccelerationStructureBuildFlags) -> Self {
        Self { flags, ..self }
    }

    /// Returns a copy with the mode `mode`.
    ///
    /// # Examples
    ///
    /// This example updates a built structure in place with moved vertices
    /// of the same shape:
    ///
    /// ```
    /// use slang_rhi::{
    ///     AccelerationStructure, AccelerationStructureBuildDesc, AccelerationStructureBuildFlags,
    ///     AccelerationStructureBuildInputTriangles, AccelerationStructureBuildInputs,
    ///     AccelerationStructureBuildMode, Buffer, CommandEncoder,
    /// };
    ///
    /// fn refit(
    ///     encoder: &mut CommandEncoder,
    ///     structure: &AccelerationStructure,
    ///     moved: &Buffer,
    ///     scratch: &Buffer,
    /// ) -> slang_rhi::Result<()> {
    ///     let geometry = [AccelerationStructureBuildInputTriangles::new(moved, 3)];
    ///     let build = AccelerationStructureBuildDesc::new(
    ///         structure,
    ///         AccelerationStructureBuildInputs::Triangles(&geometry),
    ///         scratch,
    ///     )
    ///     .with_flags(AccelerationStructureBuildFlags::ALLOW_UPDATE)
    ///     .with_mode(AccelerationStructureBuildMode::Update { source: structure });
    ///     encoder.build_acceleration_structure(&build)
    /// }
    /// # let _ = refit;
    /// ```
    #[must_use]
    pub fn with_mode(self, mode: AccelerationStructureBuildMode<'a>) -> Self {
        Self { mode, ..self }
    }

    /// Returns a copy that writes the compacted size of the built structure
    /// into `query`, which needs
    /// [`AccelerationStructureBuildFlags::ALLOW_COMPACTION`].
    ///
    /// # Examples
    ///
    /// See the example of [`CompactedSizeQuery`].
    #[must_use]
    pub fn with_compacted_size_query(self, query: &'a CompactedSizeQuery) -> Self {
        Self {
            query: Some(query),
            ..self
        }
    }
}

/// One instance of a bottom-level acceleration structure, which an
/// [`InstanceBuffer`] holds for a top-level structure.
///
/// The transform is a matrix of 3 rows and 4 columns, which maps the
/// coordinates of the bottom-level structure to those of the top-level
/// structure, with the translation in its fourth column. Its first three
/// columns form a matrix that has an inverse, so an instance cannot be
/// flattened to a plane. The identifier and the offset of the hit group are
/// below 2^24 on every device type. The record that Vulkan and Direct3D 12
/// read holds each in 24 bits. The record of OptiX on a CUDA device holds each
/// in 32 bits, and the crate keeps the same bound there, so that one program
/// gives the same errors on every device. A ray hits the instance only when
/// its mask and the mask of the instance share a bit.
///
/// # Examples
///
/// This example places a structure at x = 2 with the identifier 7:
///
/// ```
/// use slang_rhi::{
///     AccelerationStructure, AccelerationStructureInstanceDesc,
///     AccelerationStructureInstanceFlags,
/// };
///
/// fn moved(structure: &AccelerationStructure) -> AccelerationStructureInstanceDesc<'_> {
///     let transform = [
///         [1.0, 0.0, 0.0, 2.0],
///         [0.0, 1.0, 0.0, 0.0],
///         [0.0, 0.0, 1.0, 0.0],
///     ];
///     AccelerationStructureInstanceDesc::new(structure, transform)
///         .with_id(7)
///         .with_mask(0x01)
///         .with_flags(AccelerationStructureInstanceFlags::FORCE_OPAQUE)
/// }
/// # let _ = moved;
/// ```
#[derive(Clone, Copy, Debug)]
pub struct AccelerationStructureInstanceDesc<'a> {
    structure: &'a AccelerationStructure,
    transform: [[f32; 4]; 3],
    id: u32,
    mask: u8,
    hit_group_offset: u32,
    flags: AccelerationStructureInstanceFlags,
}

impl<'a> AccelerationStructureInstanceDesc<'a> {
    /// Creates an instance of `structure` with the transform `transform`, the
    /// identifier 0, the mask `0xFF`, the offset of the hit group 0, and no
    /// flags.
    ///
    /// # Examples
    ///
    /// See the example of [`AccelerationStructureInstanceDesc`].
    #[must_use]
    pub fn new(structure: &'a AccelerationStructure, transform: [[f32; 4]; 3]) -> Self {
        Self {
            structure,
            transform,
            id: 0,
            mask: 0xFF,
            hit_group_offset: 0,
            flags: AccelerationStructureInstanceFlags::empty(),
        }
    }

    /// Returns a copy with the identifier `id`, which a shader reads as the
    /// instance identifier of a hit.
    ///
    /// # Examples
    ///
    /// See the example of [`AccelerationStructureInstanceDesc`].
    #[must_use]
    pub fn with_id(self, id: u32) -> Self {
        Self { id, ..self }
    }

    /// Returns a copy with the mask `mask`.
    ///
    /// # Examples
    ///
    /// See the example of [`AccelerationStructureInstanceDesc`].
    #[must_use]
    pub fn with_mask(self, mask: u8) -> Self {
        Self { mask, ..self }
    }

    /// Returns a copy with the offset `offset` of the hit group of the
    /// instance in the shader table of a ray tracing pipeline.
    ///
    /// # Examples
    ///
    /// See the example of [`AccelerationStructureInstanceDesc`].
    #[must_use]
    pub fn with_hit_group_offset(self, offset: u32) -> Self {
        Self {
            hit_group_offset: offset,
            ..self
        }
    }

    /// Returns a copy with the flags `flags`.
    ///
    /// # Examples
    ///
    /// See the example of [`AccelerationStructureInstanceDesc`].
    #[must_use]
    pub fn with_flags(self, flags: AccelerationStructureInstanceFlags) -> Self {
        Self { flags, ..self }
    }
}

/// The record of one instance that the device reads, in the layout that
/// Direct3D 12 and Vulkan define for an instance: the transform, then the
/// identifier in the low 24 bits and the mask in the high 8 bits of one
/// `u32`, then the offset of the hit group in the low 24 bits and the flags
/// in the high 8 bits of another, then the handle of the structure.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct InstanceRecord {
    transform: [[f32; 4]; 3],
    id_and_mask: u32,
    hit_group_and_flags: u32,
    handle: u64,
}

impl InstanceRecord {
    /// Packs the fields of a record, whose identifier, offset of the hit
    /// group, and flags the caller checked to fit 24, 24, and 8 bits.
    fn new(
        transform: [[f32; 4]; 3],
        id: u32,
        mask: u8,
        hit_group_offset: u32,
        flags: AccelerationStructureInstanceFlags,
        handle: u64,
    ) -> Self {
        Self {
            transform,
            id_and_mask: id | (u32::from(mask) << 24),
            hit_group_and_flags: hit_group_offset | (flags.bits() << 24),
            handle,
        }
    }

    /// Appends the 64 bytes of the record, field by field in the order and
    /// the byte order of its layout, which leaves no padding.
    fn write(&self, out: &mut Vec<u8>) {
        for value in self.transform.iter().flatten() {
            out.extend_from_slice(&value.to_ne_bytes());
        }
        out.extend_from_slice(&self.id_and_mask.to_ne_bytes());
        out.extend_from_slice(&self.hit_group_and_flags.to_ne_bytes());
        out.extend_from_slice(&self.handle.to_ne_bytes());
    }
}

/// Returns the record of one instance that OptiX reads, in the type of the
/// bindings, whose layout the binding generator takes from the header of
/// slang-rhi: the transform, then the identifier, the offset of the hit
/// group, the mask, and the flags as four `u32` values, then the traversable
/// handle of the structure and two `u32` values of padding.
///
/// The bits of [`AccelerationStructureInstanceFlags`] are those of the flags
/// of OptiX with the same effects, so the record holds them unchanged.
fn optix_record(
    transform: [[f32; 4]; 3],
    id: u32,
    mask: u8,
    hit_group_offset: u32,
    flags: AccelerationStructureInstanceFlags,
    handle: u64,
) -> AccelerationStructureInstanceDescOptix {
    AccelerationStructureInstanceDescOptix {
        transform,
        instanceId: id,
        sbtOffset: hit_group_offset,
        visibilityMask: u32::from(mask),
        flags: flags.bits(),
        traversableHandle: handle,
        pad: [0; 2],
    }
}

/// Appends the 80 bytes of `record`, field by field in the order and the
/// byte order of its layout, which leaves no padding between fields.
fn write_optix_record(record: &AccelerationStructureInstanceDescOptix, out: &mut Vec<u8>) {
    for value in record.transform.iter().flatten() {
        out.extend_from_slice(&value.to_ne_bytes());
    }
    for value in [
        record.instanceId,
        record.sbtOffset,
        record.visibilityMask,
        record.flags,
    ] {
        out.extend_from_slice(&value.to_ne_bytes());
    }
    out.extend_from_slice(&record.traversableHandle.to_ne_bytes());
    for value in record.pad {
        out.extend_from_slice(&value.to_ne_bytes());
    }
}

/// The layout of the records of instances that a device reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecordLayout {
    /// The record of 64 bytes that Direct3D 12 and Vulkan define.
    Standard,
    /// The record of 80 bytes of OptiX, which a CUDA device reads.
    Optix,
}

impl RecordLayout {
    /// Returns `structure` as an instance record of the layout names it now.
    fn named(self, structure: Retained) -> Named {
        let handle = match self {
            Self::Standard => None,
            Self::Optix => Some(structure.state.borrow().handle),
        };
        Named { structure, handle }
    }

    /// Returns the handles that instance records of the layout hold when they
    /// name the structures of `states` now.
    fn handles<'a>(self, states: impl Iterator<Item = &'a SharedState>) -> InstanceHandles {
        match self {
            Self::Standard => None,
            Self::Optix => Some(
                states
                    .map(|state| InstanceHandle {
                        state: Rc::as_ptr(state),
                        count: state.borrow().handle,
                    })
                    .collect(),
            ),
        }
    }

    fn of(device_type: DeviceType) -> Self {
        if device_type == DeviceType::Cuda {
            Self::Optix
        } else {
            Self::Standard
        }
    }

    /// The size in bytes of one record, which is also the stride of the
    /// records in an instance buffer.
    fn size(self) -> u32 {
        match self {
            Self::Standard => 64,
            Self::Optix => 80,
        }
    }

    /// Returns the handles that `read` reads for the structures of the
    /// instances. For the layout of OptiX, it first runs `wait`, because a
    /// CUDA device gives a structure its handle only when its build has run.
    fn read_handles(
        self,
        wait: impl FnOnce() -> Result<()>,
        read: impl FnOnce() -> Result<Vec<u64>>,
    ) -> Result<Vec<u64>> {
        if self == Self::Optix {
            wait()?;
        }
        read()
    }

    /// Returns the raw input of a build of `count` instances from `buffer`,
    /// whose records have this layout, with the size of a record as the
    /// stride.
    fn instances_input(
        self,
        buffer: BufferOffsetPair,
        count: u32,
    ) -> AccelerationStructureBuildInputInstances {
        AccelerationStructureBuildInputInstances {
            instanceBuffer: buffer,
            instanceStride: self.size(),
            instanceCount: count,
        }
    }

    /// Appends the record of `instance`, whose structure has the handle
    /// `handle`, in this layout.
    fn write(
        self,
        instance: &AccelerationStructureInstanceDesc<'_>,
        handle: u64,
        out: &mut Vec<u8>,
    ) {
        match self {
            Self::Standard => InstanceRecord::new(
                instance.transform,
                instance.id,
                instance.mask,
                instance.hit_group_offset,
                instance.flags,
                handle,
            )
            .write(out),
            Self::Optix => write_optix_record(
                &optix_record(
                    instance.transform,
                    instance.id,
                    instance.mask,
                    instance.hit_group_offset,
                    instance.flags,
                    handle,
                ),
                out,
            ),
        }
    }
}

/// Returns `handle`, the handle of a bottom-level structure that a submitted
/// command buffer built, or an error of kind `Failed` when it is 0, which
/// names no structure.
fn check_handle(handle: u64, operation: Operation) -> Result<u64> {
    if handle == 0 {
        return Err(Error::failed(
            operation,
            "slang-rhi gave a built bottom-level structure the handle 0",
        ));
    }
    Ok(handle)
}

/// A buffer of the records of instances of bottom-level acceleration
/// structures, which a build of a top-level structure reads.
///
/// Create one with [`Device::create_instance_buffer`]. It holds a clone of
/// every structure that its instances name, so they stay alive while it
/// lives, and a build of a top-level structure takes those clones, so they
/// stay alive while the top-level structure names them.
///
/// On Vulkan and Direct3D 12, a record names its structure by an address that
/// stays the same, so an instance buffer may serve builds after a change of
/// that structure. On CUDA, a record holds the handle of OptiX, which a build
/// of the structure or a copy into it may change, and an update in place does
/// not. [`CommandQueue::submit`](crate::CommandQueue::submit) therefore
/// refuses a build on CUDA from an instance buffer that is older than such a
/// build or copy, so create the instance buffer again after it.
///
/// [`Clone`] returns another handle to the same buffer.
///
/// An instance buffer is neither [`Send`] nor [`Sync`], because slang-rhi
/// documents no rule for the use of its objects from several threads.
///
/// # Examples
///
/// See the example of
/// [`CommandEncoder::build_acceleration_structure`].
///
/// An instance buffer cannot move to another thread, so this example does
/// not compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::InstanceBuffer>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::InstanceBuffer>();
/// ```
#[derive(Clone, Debug)]
pub struct InstanceBuffer {
    buffer: Buffer,
    count: u32,
    layout: RecordLayout,
    /// Each structure that an instance names, once, with the index of the
    /// first instance that names it, in the order of these indexes.
    structures: Vec<(u32, Named)>,
    handles: InstanceHandles,
}

/// Returns those of `structures` that the first `count` instances name, where
/// each comes with the index of the first instance that names it, in the order
/// of these indexes.
fn named_by(structures: &[(u32, Named)], count: u32) -> impl Iterator<Item = &Named> {
    structures
        .iter()
        .take_while(move |(first, _)| *first < count)
        .map(|(_, named)| named)
}

impl InstanceBuffer {
    /// Returns the structures that the first `count` instances name.
    fn structures_of(&self, count: u32) -> impl Iterator<Item = &Named> {
        named_by(&self.structures, count)
    }

    /// Returns the number of instances of the buffer.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    #[must_use]
    pub fn count(&self) -> u32 {
        self.count
    }
}

/// A query of the compacted size of an acceleration structure, which a build
/// writes and [`CompactedSizeQuery::read`] reads.
///
/// Create one with [`Device::create_compacted_size_query`], and pass it to
/// [`AccelerationStructureBuildDesc::with_compacted_size_query`]. The query
/// measures the structure of the last submitted build that names it, and its
/// result becomes available once the device has run that build. The size that
/// it reads is what a copy with [`AccelerationStructureCopyMode::Compact`]
/// needs.
///
/// [`Clone`] returns another handle to the same query, which adds a reference
/// to it in slang-rhi, so a build that names either handle writes both.
///
/// A query is neither [`Send`] nor [`Sync`], because slang-rhi documents no
/// rule for the use of its objects from several threads.
///
/// # Examples
///
/// This example builds a structure with the query, compacts it into a new
/// structure of the reported size, and returns the compacted structure:
///
/// ```no_run
/// use slang_rhi::{
///     AccelerationStructure, AccelerationStructureBuildDesc, AccelerationStructureBuildFlags,
///     AccelerationStructureBuildInputTriangles, AccelerationStructureBuildInputs,
///     AccelerationStructureCopyMode, Buffer, CommandQueue, Device,
/// };
///
/// fn compacted(
///     device: &Device,
///     queue: &CommandQueue,
///     structure: &AccelerationStructure,
///     vertices: &Buffer,
///     scratch: &Buffer,
/// ) -> slang_rhi::Result<AccelerationStructure> {
///     let query = device.create_compacted_size_query()?;
///     let geometry = [AccelerationStructureBuildInputTriangles::new(vertices, 3)];
///     let build = AccelerationStructureBuildDesc::new(
///         structure,
///         AccelerationStructureBuildInputs::Triangles(&geometry),
///         scratch,
///     )
///     .with_flags(AccelerationStructureBuildFlags::ALLOW_COMPACTION)
///     .with_compacted_size_query(&query);
///     let mut encoder = queue.create_command_encoder()?;
///     encoder.build_acceleration_structure(&build)?;
///     queue.submit([encoder.finish()?])?;
///     queue.wait_on_host()?;
///     let size = query.read()?.expect("the build has run");
///     let compact = device.create_acceleration_structure(
///         structure.kind(),
///         size,
///         AccelerationStructureBuildFlags::ALLOW_COMPACTION,
///     )?;
///     let mut encoder = queue.create_command_encoder()?;
///     encoder.copy_acceleration_structure(
///         &compact,
///         structure,
///         AccelerationStructureCopyMode::Compact,
///     )?;
///     queue.submit([encoder.finish()?])?;
///     Ok(compact)
/// }
/// # let _ = compacted;
/// ```
///
/// A query cannot move to another thread, so this example does not compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::CompactedSizeQuery>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::CompactedSizeQuery>();
/// ```
#[derive(Clone, Debug)]
pub struct CompactedSizeQuery {
    raw: Owned<IQueryPool>,
    device: Device,
    target: SharedTarget,
}

impl CompactedSizeQuery {
    /// Returns the compacted size in bytes of the structure of the last
    /// submitted build that names the query, or `None` when no submitted
    /// build names it or the device has not run that build yet.
    ///
    /// The call does not wait for the device, so wait for the queue first,
    /// with [`CommandQueue::wait_on_host`](crate::CommandQueue::wait_on_host),
    /// to be sure of a size. The size becomes the compacted size of that
    /// structure, which a copy with [`AccelerationStructureCopyMode::Compact`]
    /// reads, unless a later build or copy has changed the structure since.
    ///
    /// # Examples
    ///
    /// See the example of [`CompactedSizeQuery`].
    ///
    /// # Errors
    ///
    /// Returns the error that slang-rhi reports for the reading of the
    /// query.
    ///
    /// # Platform support
    ///
    /// On Direct3D 12, the device can be removed while the program runs, such
    /// as by a reset of the driver. The call can then return the size of a
    /// build that never finished, and the value is wrong. This was read in the
    /// source of slang-rhi and not observed. To detect it, signal a fence with
    /// [`CommandQueue::submit_with`](crate::CommandQueue::submit_with), and
    /// call [`Fence::current_value`](crate::Fence::current_value) after the
    /// read. That call returns an error once the device is removed.
    pub fn read(&self) -> Result<Option<u64>> {
        let Some(target) = self.target.borrow().clone() else {
            return Ok(None);
        };
        let pool = self.raw.as_non_null();
        let operation = Operation::ReadCompactedSize;
        // SAFETY: the pool is live while `self` lives and holds one query.
        if !unsafe { is_resolved(pool, 1, operation) }? {
            return Ok(None);
        }
        let mut size = 0;
        // SAFETY: as above, and the slice holds the one value of the query.
        unsafe { read_results(pool, 1, slice::from_mut(&mut size), operation) }?;
        record_compacted_size(&target, size);
        Ok(Some(size))
    }
}

/// Records `size` as the compacted size of the structure of `target`, unless
/// the structure is gone or a later build or copy changed it.
fn record_compacted_size(target: &QueryTarget, size: u64) {
    if let Some(state) = target.state.upgrade() {
        let mut state = state.borrow_mut();
        if state.generation == target.generation {
            state.compacted_size = Some(size);
        }
    }
}

/// What the checks read of a geometry of triangles.
#[derive(Clone, Debug)]
struct TriangleFacts {
    vertices: Region,
    offset: u64,
    stride: u32,
    count: u32,
    indices: Option<(Region, u32)>,
    flags: AccelerationStructureGeometryFlags,
    micromap: Option<LinkFacts>,
}

/// What the checks read of a geometry of boxes.
#[derive(Clone, Copy, Debug)]
struct AabbFacts {
    boxes: Region,
    offset: u64,
    stride: u32,
    count: u32,
    flags: AccelerationStructureGeometryFlags,
}

/// What the checks read of the inputs of a build.
#[derive(Clone, Debug)]
enum InputFacts {
    Triangles(Vec<TriangleFacts>),
    Aabbs(Vec<AabbFacts>),
    Spheres(Vec<SphereFacts>),
    SweptSpheres(Vec<SweptSphereFacts>),
    Instances {
        device: NonNull<IDevice>,
        available: u32,
        count: u32,
        bottom_levels: Vec<NonNull<IAccelerationStructure>>,
        handles: InstanceHandles,
    },
}

impl AccelerationStructureBuildInputs<'_> {
    /// Returns the buffers of geometry that a build of the inputs reads. The
    /// buffer of an [`InstanceBuffer`] is missing, because no caller can name
    /// it as another buffer of a build.
    fn buffers(&self) -> Vec<NonNull<IBuffer>> {
        match *self {
            Self::Triangles(geometries) => geometries
                .iter()
                .flat_map(|geometry| {
                    let indices = geometry.indices.map(|(indices, _)| indices);
                    let link = geometry.micromap.and_then(|link| link.index_buffer());
                    std::iter::once(geometry.vertices)
                        .chain(indices)
                        .map(Buffer::as_non_null)
                        .chain(link)
                })
                .collect(),
            Self::ProceduralPrimitives(geometries) => geometries
                .iter()
                .map(|geometry| geometry.boxes.as_non_null())
                .collect(),
            Self::Spheres(geometries) => geometries
                .iter()
                .flat_map(AccelerationStructureBuildInputSpheres::buffers)
                .collect(),
            Self::LinearSweptSpheres(geometries) => geometries
                .iter()
                .flat_map(AccelerationStructureBuildInputLinearSweptSpheres::buffers)
                .collect(),
            Self::Instances { .. } => Vec::new(),
        }
    }
}

impl InputFacts {
    fn of(inputs: &AccelerationStructureBuildInputs<'_>) -> Self {
        match *inputs {
            AccelerationStructureBuildInputs::Triangles(geometries) => Self::Triangles(
                geometries
                    .iter()
                    .map(|geometry| TriangleFacts {
                        vertices: Region::of(geometry.vertices),
                        offset: geometry.offset,
                        stride: geometry.stride,
                        count: geometry.vertex_count,
                        indices: geometry
                            .indices
                            .map(|(indices, count)| (Region::of(indices), count)),
                        flags: geometry.flags,
                        micromap: geometry.micromap.map(|link| link.facts()),
                    })
                    .collect(),
            ),
            AccelerationStructureBuildInputs::ProceduralPrimitives(geometries) => Self::Aabbs(
                geometries
                    .iter()
                    .map(|geometry| AabbFacts {
                        boxes: Region::of(geometry.boxes),
                        offset: geometry.offset,
                        stride: geometry.stride,
                        count: geometry.count,
                        flags: geometry.flags,
                    })
                    .collect(),
            ),
            AccelerationStructureBuildInputs::Spheres(geometries) => Self::Spheres(
                geometries
                    .iter()
                    .map(AccelerationStructureBuildInputSpheres::facts)
                    .collect(),
            ),
            AccelerationStructureBuildInputs::LinearSweptSpheres(geometries) => Self::SweptSpheres(
                geometries
                    .iter()
                    .map(AccelerationStructureBuildInputLinearSweptSpheres::facts)
                    .collect(),
            ),
            AccelerationStructureBuildInputs::Instances { buffer, count } => Self::Instances {
                device: buffer.buffer.device_ptr(),
                available: buffer.count,
                count,
                bottom_levels: buffer
                    .structures_of(count)
                    .map(|named| named.structure.structure.as_non_null())
                    .collect(),
                handles: buffer.handles.clone(),
            },
        }
    }
}

/// Checks that `flags` holds only defined flags, and not both preferences.
fn check_flags(flags: AccelerationStructureBuildFlags, operation: Operation) -> Result<()> {
    let unknown = flags.bits() & !AccelerationStructureBuildFlags::all().bits();
    if unknown != 0 {
        return Err(Error::invalid(
            operation,
            format!("the build flags hold the unknown bits {unknown:#x}"),
        ));
    }
    if flags.contains(
        AccelerationStructureBuildFlags::PREFER_FAST_TRACE
            | AccelerationStructureBuildFlags::PREFER_FAST_BUILD,
    ) {
        return Err(Error::invalid(
            operation,
            "the build flags hold both PREFER_FAST_TRACE and PREFER_FAST_BUILD, which Vulkan forbids together",
        ));
    }
    Ok(())
}

/// Checks that geometry flags hold only defined flags.
fn check_geometry_flags(
    flags: AccelerationStructureGeometryFlags,
    operation: Operation,
) -> Result<()> {
    let unknown = flags.bits() & !AccelerationStructureGeometryFlags::all().bits();
    if unknown == 0 {
        Ok(())
    } else {
        Err(Error::invalid(
            operation,
            format!("the geometry flags hold the unknown bits {unknown:#x}"),
        ))
    }
}

/// Checks that a buffer of a geometry belongs to `device` and has the use of
/// a build input.
fn check_input_buffer(
    region: &Region,
    device: NonNull<IDevice>,
    what: &str,
    operation: Operation,
) -> Result<()> {
    check_region(
        region,
        device,
        BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT,
        what,
        operation,
    )
}

/// Checks that elements of `element` bytes, `stride` bytes apart from
/// `offset`, have a stride of at least one element, and that the stride and
/// the offset are multiples of `alignment`.
fn check_layout(
    offset: u64,
    stride: u32,
    element: u32,
    alignment: u32,
    what: &str,
    operation: Operation,
) -> Result<()> {
    if stride < element {
        return Err(Error::invalid(
            operation,
            format!(
                "the stride {stride} of {what} is less than the {element} bytes of one element"
            ),
        ));
    }
    if !stride.is_multiple_of(alignment) || !offset.is_multiple_of(u64::from(alignment)) {
        return Err(Error::invalid(
            operation,
            format!(
                "the stride {stride} and the offset {offset} of {what} are not both multiples of {alignment}"
            ),
        ));
    }
    Ok(())
}

/// Checks that `count` elements of `element` bytes, `stride` bytes apart from
/// `offset`, end inside a buffer of `size` bytes, where `count` is above 0.
fn check_span(
    offset: u64,
    count: u32,
    stride: u32,
    element: u32,
    size: u64,
    what: &str,
    operation: Operation,
) -> Result<()> {
    let end = u64::from(count)
        .checked_sub(1)
        .and_then(|last| last.checked_mul(u64::from(stride)))
        .and_then(|last| last.checked_add(offset))
        .and_then(|last| last.checked_add(u64::from(element)));
    match end {
        Some(end) if end <= size => Ok(()),
        _ => Err(Error::invalid(
            operation,
            format!(
                "{count} elements of {what}, {stride} bytes apart from the offset {offset}, do not fit the {size} bytes of its buffer"
            ),
        )),
    }
}

/// Checks a geometry of triangles of a build on `device` and returns its
/// shape.
fn check_triangles(
    facts: &TriangleFacts,
    device: NonNull<IDevice>,
    operation: Operation,
) -> Result<TriangleShape> {
    if facts.count == 0 {
        return Err(Error::invalid(operation, "a geometry has no vertices"));
    }
    check_geometry_flags(facts.flags, operation)?;
    check_input_buffer(&facts.vertices, device, "the vertex buffer", operation)?;
    check_layout(
        facts.offset,
        facts.stride,
        VERTEX_SIZE,
        4,
        "the vertices",
        operation,
    )?;
    check_span(
        facts.offset,
        facts.count,
        facts.stride,
        VERTEX_SIZE,
        facts.vertices.size,
        "the vertices",
        operation,
    )?;
    if let Some((indices, count)) = &facts.indices {
        if *count == 0 || count % 3 != 0 {
            return Err(Error::invalid(
                operation,
                format!("the index count {count} is not a multiple of 3 above 0"),
            ));
        }
        check_input_buffer(indices, device, "the index buffer", operation)?;
        check_span(
            0,
            *count,
            INDEX_SIZE,
            INDEX_SIZE,
            indices.size,
            "the indices",
            operation,
        )?;
    } else if !facts.count.is_multiple_of(3) {
        return Err(Error::invalid(
            operation,
            format!(
                "the vertex count {} of a geometry without indices is not a multiple of 3",
                facts.count
            ),
        ));
    }
    let index_count = facts.indices.map(|(_, count)| count);
    let triangle_count = index_count.unwrap_or(facts.count) / 3;
    let micromap = facts
        .micromap
        .as_ref()
        .map(|link| check_link(link, triangle_count, device, operation))
        .transpose()?;
    Ok(TriangleShape {
        vertex_count: facts.count,
        index_count,
        flags: facts.flags,
        micromap,
    })
}

/// Checks a geometry of boxes of a build on `device` and returns its shape.
fn check_aabbs(
    facts: &AabbFacts,
    device: NonNull<IDevice>,
    operation: Operation,
) -> Result<AabbShape> {
    if facts.count == 0 {
        return Err(Error::invalid(operation, "a geometry has no boxes"));
    }
    check_geometry_flags(facts.flags, operation)?;
    check_input_buffer(&facts.boxes, device, "the box buffer", operation)?;
    check_layout(
        facts.offset,
        facts.stride,
        AABB_SIZE,
        8,
        "the boxes",
        operation,
    )?;
    check_span(
        facts.offset,
        facts.count,
        facts.stride,
        AABB_SIZE,
        facts.boxes.size,
        "the boxes",
        operation,
    )?;
    Ok(AabbShape {
        count: facts.count,
        flags: facts.flags,
    })
}

/// Checks that the device of `info` offers the features that `inputs` use,
/// beyond acceleration structures, and takes their form.
fn check_supported(inputs: &InputFacts, info: &DeviceInfo, operation: Operation) -> Result<()> {
    match inputs {
        InputFacts::Triangles(geometries) => geometries
            .iter()
            .filter_map(|geometry| geometry.micromap.as_ref())
            .try_for_each(|link| {
                GeometryFeature::OPACITY_MICROMAPS.check(info, operation)?;
                check_link_form(link, info.device_type(), operation)
            }),
        InputFacts::Spheres(_) => GeometryFeature::SPHERES.check(info, operation),
        InputFacts::SweptSpheres(geometries) => {
            GeometryFeature::LINEAR_SWEPT_SPHERES.check(info, operation)?;
            geometries.iter().try_for_each(|geometry| {
                check_swept_sphere_form(geometry, info.device_type(), operation)
            })
        }
        InputFacts::Aabbs(_) | InputFacts::Instances { .. } => Ok(()),
    }
}

/// Checks that the device of `info` offers the features that the flags `flags`
/// of the instances of a new instance buffer use.
fn check_instance_flags(
    flags: impl IntoIterator<Item = AccelerationStructureInstanceFlags>,
    info: &DeviceInfo,
) -> Result<()> {
    if flags.into_iter().any(|flags| {
        flags.contains(AccelerationStructureInstanceFlags::FORCE_OPACITY_MICROMAP_2_STATE)
    }) {
        GeometryFeature::OPACITY_MICROMAPS.check(info, Operation::CreateInstanceBuffer)?;
    }
    Ok(())
}

/// Checks the inputs of a build on `device` and returns their shape.
fn check_inputs(
    facts: &InputFacts,
    device: NonNull<IDevice>,
    operation: Operation,
) -> Result<Shape> {
    let shape = match facts {
        InputFacts::Triangles(geometries) => Shape::Triangles(
            geometries
                .iter()
                .map(|geometry| check_triangles(geometry, device, operation))
                .collect::<Result<_>>()?,
        ),
        InputFacts::Aabbs(geometries) => Shape::Aabbs(
            geometries
                .iter()
                .map(|geometry| check_aabbs(geometry, device, operation))
                .collect::<Result<_>>()?,
        ),
        InputFacts::Spheres(geometries) => Shape::Spheres(
            geometries
                .iter()
                .map(|geometry| check_spheres(geometry, device, operation))
                .collect::<Result<_>>()?,
        ),
        InputFacts::SweptSpheres(geometries) => Shape::SweptSpheres(
            geometries
                .iter()
                .map(|geometry| check_swept_spheres(geometry, device, operation))
                .collect::<Result<_>>()?,
        ),
        InputFacts::Instances {
            device: buffer_device,
            available,
            count,
            ..
        } => {
            check_device(*buffer_device, device, "the instance buffer", operation)?;
            if *count == 0 || count > available {
                return Err(Error::invalid(
                    operation,
                    format!(
                        "the build reads {count} instances of an instance buffer of {available}"
                    ),
                ));
            }
            Shape::Instances(*count)
        }
    };
    let geometries = match &shape {
        Shape::Triangles(geometries) => geometries.len(),
        Shape::Aabbs(geometries) => geometries.len(),
        Shape::Spheres(geometries) => geometries.len(),
        Shape::SweptSpheres(geometries) => geometries.len(),
        Shape::Instances(_) => 1,
    };
    if geometries == 0 {
        return Err(Error::invalid(operation, "the build has no geometry"));
    }
    if u32::try_from(geometries).is_err() {
        return Err(Error::invalid(
            operation,
            "the build has too many geometries",
        ));
    }
    Ok(shape)
}

/// Checks that no build or copy of `recording` writes `structure`, which a
/// later command of the same command buffer reads, because slang-rhi orders
/// no read of an acceleration structure after such a write within one
/// command buffer.
fn check_not_written(
    recording: &Recording,
    structure: NonNull<IAccelerationStructure>,
    what: &str,
    operation: Operation,
) -> Result<()> {
    if recording.writes(structure) {
        Err(Error::invalid(
            operation,
            format!(
                "{what} is written by a build or a copy of the same command encoder, so submit that command buffer first"
            ),
        ))
    } else {
        Ok(())
    }
}

/// Checks that the structure of `facts` is built.
fn check_built<'f>(
    facts: &'f StructureFacts,
    what: &str,
    operation: Operation,
) -> Result<&'f Built> {
    facts.built.as_deref().ok_or_else(|| {
        Error::invalid(
            operation,
            format!("{what} is not built by a submitted command buffer"),
        )
    })
}

/// Checks that a shader of the device `device` can trace the structure of
/// `facts`, a top-level one that a submitted command buffer built.
fn check_traceable(
    facts: &StructureFacts,
    device: NonNull<IDevice>,
    operation: Operation,
) -> Result<()> {
    check_device(
        facts.device,
        device,
        "the acceleration structure",
        operation,
    )?;
    if facts.kind != AccelerationStructureKind::TopLevel {
        return Err(Error::invalid(
            operation,
            "a shader binds only a top-level acceleration structure",
        ));
    }
    check_built(facts, "the acceleration structure", operation).map(drop)
}

/// Checks that a shader object of `device`, whose command encoder holds
/// `recording`, can bind the structure of `facts`.
fn check_bindable(
    facts: &StructureFacts,
    device: NonNull<IDevice>,
    recording: &Recording,
) -> Result<()> {
    let operation = Operation::SetAccelerationStructure;
    check_traceable(facts, device, operation)?;
    check_not_written(
        recording,
        facts.raw,
        "the acceleration structure",
        operation,
    )?;
    if facts
        .bottom_levels
        .iter()
        .any(|bottom_level| recording.writes(*bottom_level))
    {
        return Err(Error::invalid(
            operation,
            "a bottom-level structure that the acceleration structure names is written by a build or a copy of the same command encoder, so submit that command buffer first, and then update or build the top-level structure before the trace",
        ));
    }
    Ok(())
}

/// What the checks read of a build.
#[derive(Clone, Debug)]
struct BuildFacts {
    destination: StructureFacts,
    scratch: Region,
    scratch_buffer: NonNull<IBuffer>,
    input_buffers: Vec<NonNull<IBuffer>>,
    flags: AccelerationStructureBuildFlags,
    source: Option<StructureFacts>,
    query: Option<NonNull<IDevice>>,
    inputs: InputFacts,
}

/// Checks a build on `device`, whose command encoder holds `recording`,
/// before the sizes of its inputs are known, and returns the shape of its
/// inputs.
fn check_build(
    facts: &BuildFacts,
    device: NonNull<IDevice>,
    recording: &Recording,
) -> Result<Shape> {
    let operation = Operation::BuildAccelerationStructure;
    check_device(
        facts.destination.device,
        device,
        "the destination",
        operation,
    )?;
    check_device(
        facts.scratch.device,
        device,
        "the scratch buffer",
        operation,
    )?;
    if let Some(query) = facts.query {
        check_device(query, device, "the query", operation)?;
    }
    check_flags(facts.flags, operation)?;
    let shape = check_inputs(&facts.inputs, device, operation)?;
    if facts.destination.kind != shape.kind() {
        return Err(Error::invalid(
            operation,
            format!(
                "the destination is {:?}, and the inputs build a {:?} structure",
                facts.destination.kind,
                shape.kind()
            ),
        ));
    }
    if !facts.scratch.usage.contains(BufferUsage::UNORDERED_ACCESS)
        || facts.scratch.memory != MemoryType::DeviceLocal
    {
        return Err(Error::invalid(
            operation,
            "the scratch buffer needs the use UNORDERED_ACCESS and DeviceLocal memory",
        ));
    }
    if facts.input_buffers.contains(&facts.scratch_buffer) {
        return Err(Error::invalid(
            operation,
            "the scratch buffer is also a buffer that the build reads",
        ));
    }
    if let Some(source) = &facts.source {
        check_update(source, facts, &shape, device, recording)?;
    }
    if facts.query.is_some()
        && !facts
            .flags
            .contains(AccelerationStructureBuildFlags::ALLOW_COMPACTION)
    {
        return Err(Error::invalid(
            operation,
            "a query of the compacted size needs the build flag ALLOW_COMPACTION",
        ));
    }
    if let InputFacts::Instances { bottom_levels, .. } = &facts.inputs {
        for bottom_level in bottom_levels {
            check_not_written(
                recording,
                *bottom_level,
                "a bottom-level structure that an instance names",
                operation,
            )?;
        }
    }
    Ok(shape)
}

/// Checks the update `facts` of the contents of `source` with inputs of the
/// shape `shape`.
fn check_update(
    source: &StructureFacts,
    facts: &BuildFacts,
    shape: &Shape,
    device: NonNull<IDevice>,
    recording: &Recording,
) -> Result<()> {
    let operation = Operation::BuildAccelerationStructure;
    check_device(source.device, device, "the source", operation)?;
    let built = check_built(source, "the source", operation)?;
    if !built
        .flags
        .contains(AccelerationStructureBuildFlags::ALLOW_UPDATE)
    {
        return Err(Error::invalid(
            operation,
            "the build of the source did not have ALLOW_UPDATE",
        ));
    }
    if built.flags != facts.flags {
        return Err(Error::invalid(
            operation,
            format!(
                "the update has the flags {:?}, and the build of the source had {:?}",
                facts.flags, built.flags
            ),
        ));
    }
    if built.shape != *shape {
        return Err(Error::invalid(
            operation,
            "the inputs of the update differ in shape from those of the build of the source: the kind and number of geometries, their counts, flags, modes, and end caps, whether they have indices, the index values of linear swept spheres and of links to micromaps, and their links to micromaps",
        ));
    }
    if source.raw != facts.destination.raw && source.kind != facts.destination.kind {
        return Err(Error::invalid(
            operation,
            "the destination of the update is neither the source nor a structure of its kind",
        ));
    }
    check_kept_handles(built, &facts.inputs)?;
    check_not_written(recording, source.raw, "the source", operation)
}

/// Checks that each instance of an update of the contents `built` holds the
/// handle that the instance at its position had in these contents, because
/// OptiX lets an update change no handle.
///
/// The records of the other graphics APIs hold no handle, and an update may
/// change the structure that an instance names there.
fn check_kept_handles(built: &Built, inputs: &InputFacts) -> Result<()> {
    let InputFacts::Instances {
        handles: Some(handles),
        count,
        ..
    } = inputs
    else {
        return Ok(());
    };
    let kept = built.handles.iter().flat_map(|handles| handles.iter());
    for ((position, handle), kept) in (0..*count).zip(handles.iter()).zip(kept) {
        let change = if handle.state != kept.state {
            "names another bottom-level structure than the instance at its position in the source"
        } else if handle.count != kept.count {
            "names a bottom-level structure that was built or copied into after the build of the source"
        } else {
            continue;
        };
        return Err(Error::invalid(
            Operation::BuildAccelerationStructure,
            format!(
                "the instance {position} of the update {change}, and an update on CUDA cannot change the handle of an instance, so build the top-level structure with AccelerationStructureBuildMode::Build"
            ),
        ));
    }
    Ok(())
}

/// Checks that a destination of `destination_size` bytes and a scratch
/// buffer of `scratch_size` bytes hold what `sizes` asks for a build, or for
/// an update of a source of `source_size` bytes when it is given.
///
/// An update writes contents of the size of those of its source, which a
/// compacted source holds in less than the size of a build.
fn check_sizes(
    destination_size: u64,
    scratch_size: u64,
    sizes: &AccelerationStructureSizes,
    source_size: Option<u64>,
) -> Result<()> {
    let operation = Operation::BuildAccelerationStructure;
    let (what, structure, scratch) = match source_size {
        Some(size) => (
            "the update",
            sizes.structure.min(size),
            sizes.update_scratch,
        ),
        None => ("the build", sizes.structure, sizes.build_scratch),
    };
    if destination_size < structure {
        return Err(Error::invalid(
            operation,
            format!("the destination has {destination_size} bytes, and {what} needs {structure}"),
        ));
    }
    if scratch_size < scratch {
        return Err(Error::invalid(
            operation,
            format!("the scratch buffer has {scratch_size} bytes, and {what} needs {scratch}"),
        ));
    }
    Ok(())
}

/// Checks a copy on `device`, whose command encoder holds `recording`, from
/// the structure of `source` into that of `destination` in the mode `mode`.
fn check_copy(
    destination: &StructureFacts,
    source: &StructureFacts,
    mode: AccelerationStructureCopyMode,
    device: NonNull<IDevice>,
    recording: &Recording,
) -> Result<()> {
    let operation = Operation::CopyAccelerationStructure;
    check_device(destination.device, device, "the destination", operation)?;
    check_device(source.device, device, "the source", operation)?;
    if destination.raw == source.raw {
        return Err(Error::invalid(
            operation,
            "the destination and the source are the same structure",
        ));
    }
    if destination.kind != source.kind {
        return Err(Error::invalid(
            operation,
            format!(
                "the destination is {:?}, and the source {:?}",
                destination.kind, source.kind
            ),
        ));
    }
    let built = check_built(source, "the source", operation)?;
    check_not_written(recording, source.raw, "the source", operation)?;
    let needed = match mode {
        AccelerationStructureCopyMode::Clone => source.size,
        AccelerationStructureCopyMode::Compact => {
            if !built
                .flags
                .contains(AccelerationStructureBuildFlags::ALLOW_COMPACTION)
            {
                return Err(Error::invalid(
                    operation,
                    "the build of the source did not have ALLOW_COMPACTION",
                ));
            }
            source.compacted_size.ok_or_else(|| {
                Error::invalid(
                    operation,
                    "no query has reported the compacted size of the last build of the source",
                )
            })?
        }
    };
    if destination.size < needed {
        return Err(Error::invalid(
            operation,
            format!(
                "the destination has {} bytes, and the copy needs {needed}",
                destination.size
            ),
        ));
    }
    Ok(())
}

/// Returns the determinant of the first three columns of `transform`.
///
/// It is finite for finite values, and it is 0 for no scale above 0, because
/// no product of three `f32` values overflows or underflows an `f64`.
fn determinant(transform: &[[f32; 4]; 3]) -> f64 {
    let [u, v, w] = transform.map(|[x, y, z, _]| [x, y, z].map(f64::from));
    u[0] * (v[1] * w[2] - v[2] * w[1]) - u[1] * (v[0] * w[2] - v[2] * w[0])
        + u[2] * (v[0] * w[1] - v[1] * w[0])
}

/// Checks one instance of a structure of `facts` for an instance buffer of
/// `device`.
fn check_instance(
    facts: &StructureFacts,
    device: NonNull<IDevice>,
    instance: (&[[f32; 4]; 3], u32, u32, AccelerationStructureInstanceFlags),
) -> Result<()> {
    let operation = Operation::CreateInstanceBuffer;
    let (transform, id, hit_group_offset, flags) = instance;
    check_device(
        facts.device,
        device,
        "the structure of an instance",
        operation,
    )?;
    if facts.kind != AccelerationStructureKind::BottomLevel {
        return Err(Error::invalid(
            operation,
            "an instance names a top-level structure, and only a bottom-level structure has instances",
        ));
    }
    check_built(facts, "the structure of an instance", operation)?;
    if id >= INSTANCE_FIELD_LIMIT || hit_group_offset >= INSTANCE_FIELD_LIMIT {
        return Err(Error::invalid(
            operation,
            format!(
                "the identifier {id} or the offset of the hit group {hit_group_offset} is not below 2^24"
            ),
        ));
    }
    let unknown = flags.bits() & !AccelerationStructureInstanceFlags::all().bits();
    if unknown != 0 {
        return Err(Error::invalid(
            operation,
            format!("the instance flags hold the unknown bits {unknown:#x}"),
        ));
    }
    if flags.contains(
        AccelerationStructureInstanceFlags::FORCE_OPAQUE
            | AccelerationStructureInstanceFlags::NO_OPAQUE,
    ) {
        return Err(Error::invalid(
            operation,
            "the instance flags hold both FORCE_OPAQUE and NO_OPAQUE, which Vulkan forbids together",
        ));
    }
    if !transform.iter().flatten().all(|value| value.is_finite()) {
        return Err(Error::invalid(
            operation,
            "the transform of an instance holds a value that is not finite",
        ));
    }
    if determinant(transform) == 0.0 {
        return Err(Error::invalid(
            operation,
            "the first three columns of the transform of an instance have the determinant 0, so the transform has no inverse",
        ));
    }
    Ok(())
}

/// Returns the raw position `offset` bytes into `buffer`.
fn buffer_at(
    buffer: NonNull<IBuffer>,
    offset: u64,
    operation: Operation,
) -> Result<BufferOffsetPair> {
    let offset = usize::try_from(offset).map_err(|_overflow| {
        Error::invalid(
            operation,
            "an offset of a geometry does not fit the platform",
        )
    })?;
    Ok(BufferOffsetPair {
        buffer: buffer.as_ptr(),
        offset,
    })
}

/// The raw inputs of a build, which point to the buffers of the inputs that
/// they were made from, and the storage of the links that they point to.
struct RawInputs {
    inputs: Vec<AccelerationStructureBuildInput>,
    #[expect(
        dead_code,
        reason = "the inputs point to the links, and nothing else reads them"
    )]
    links: RawLinks,
}

impl RawInputs {
    /// Converts checked inputs to the raw inputs of slang-rhi.
    fn new(inputs: &AccelerationStructureBuildInputs<'_>, operation: Operation) -> Result<Self> {
        let pair = |buffer: &Buffer, at: u64| buffer_at(buffer.as_non_null(), at, operation);
        let link_facts: Vec<Option<LinkFacts>> = match *inputs {
            AccelerationStructureBuildInputs::Triangles(geometries) => geometries
                .iter()
                .map(|geometry| geometry.micromap.map(|link| link.facts()))
                .collect(),
            AccelerationStructureBuildInputs::ProceduralPrimitives(_)
            | AccelerationStructureBuildInputs::Spheres(_)
            | AccelerationStructureBuildInputs::LinearSweptSpheres(_)
            | AccelerationStructureBuildInputs::Instances { .. } => Vec::new(),
        };
        let links = RawLinks::new(link_facts.iter().map(Option::as_ref), operation)?;
        let inputs = match *inputs {
            AccelerationStructureBuildInputs::Triangles(geometries) => geometries
                .iter()
                .enumerate()
                .map(|(index, geometry)| {
                    let mut triangles = slang_rhi_sys::AccelerationStructureBuildInputTriangles {
                        next: links.next(index),
                        vertexBufferCount: 1,
                        vertexFormat: slang_rhi_sys::Format::RGB32Float,
                        vertexCount: geometry.vertex_count,
                        vertexStride: geometry.stride,
                        flags: geometry.flags.to_raw(),
                        ..slang_rhi_sys::AccelerationStructureBuildInputTriangles::default()
                    };
                    triangles.vertexBuffers[0] = pair(geometry.vertices, geometry.offset)?;
                    if let Some((indices, count)) = geometry.indices {
                        triangles.indexBuffer = pair(indices, 0)?;
                        triangles.indexFormat = slang_rhi_sys::IndexFormat::Uint32;
                        triangles.indexCount = count;
                    }
                    Ok(AccelerationStructureBuildInput {
                        r#type: AccelerationStructureBuildInputType::Triangles,
                        anon0: AccelerationStructureBuildInput_anon0 { triangles },
                    })
                })
                .collect::<Result<_>>()?,
            AccelerationStructureBuildInputs::ProceduralPrimitives(geometries) => geometries
                .iter()
                .map(|geometry| {
                    let mut procedural = slang_rhi_sys::AccelerationStructureBuildInputProceduralPrimitives {
                        aabbBufferCount: 1,
                        aabbStride: geometry.stride,
                        primitiveCount: geometry.count,
                        flags: geometry.flags.to_raw(),
                        ..slang_rhi_sys::AccelerationStructureBuildInputProceduralPrimitives::default()
                    };
                    procedural.aabbBuffers[0] = pair(geometry.boxes, geometry.offset)?;
                    Ok(AccelerationStructureBuildInput {
                        r#type: AccelerationStructureBuildInputType::ProceduralPrimitives,
                        anon0: AccelerationStructureBuildInput_anon0 {
                            proceduralPrimitives: procedural,
                        },
                    })
                })
                .collect::<Result<_>>()?,
            AccelerationStructureBuildInputs::Spheres(geometries) => geometries
                .iter()
                .map(|geometry| {
                    Ok(AccelerationStructureBuildInput {
                        r#type: AccelerationStructureBuildInputType::Spheres,
                        anon0: AccelerationStructureBuildInput_anon0 {
                            spheres: geometry.to_raw(operation)?,
                        },
                    })
                })
                .collect::<Result<_>>()?,
            AccelerationStructureBuildInputs::LinearSweptSpheres(geometries) => geometries
                .iter()
                .map(|geometry| {
                    Ok(AccelerationStructureBuildInput {
                        r#type: AccelerationStructureBuildInputType::LinearSweptSpheres,
                        anon0: AccelerationStructureBuildInput_anon0 {
                            linearSweptSpheres: geometry.to_raw(operation)?,
                        },
                    })
                })
                .collect::<Result<_>>()?,
            AccelerationStructureBuildInputs::Instances { buffer, count } => {
                vec![AccelerationStructureBuildInput {
                    r#type: AccelerationStructureBuildInputType::Instances,
                    anon0: AccelerationStructureBuildInput_anon0 {
                        instances: buffer
                            .layout
                            .instances_input(pair(&buffer.buffer, 0)?, count),
                    },
                }]
            }
        };
        Ok(Self { inputs, links })
    }

    /// Returns the descriptor of a build or an update of these inputs with
    /// `flags`, which points into `self`.
    fn desc(
        &self,
        flags: AccelerationStructureBuildFlags,
        update: bool,
    ) -> Result<slang_rhi_sys::AccelerationStructureBuildDesc> {
        let count = u32::try_from(self.inputs.len()).map_err(|_overflow| {
            Error::invalid(
                Operation::BuildAccelerationStructure,
                "the build has too many geometries",
            )
        })?;
        Ok(slang_rhi_sys::AccelerationStructureBuildDesc {
            inputs: self.inputs.as_ptr(),
            inputCount: count,
            mode: if update {
                slang_rhi_sys::AccelerationStructureBuildMode::Update
            } else {
                slang_rhi_sys::AccelerationStructureBuildMode::Build
            },
            flags: flags.to_raw(),
            ..slang_rhi_sys::AccelerationStructureBuildDesc::default()
        })
    }
}

impl Device {
    /// Returns the sizes that a build of `inputs` with the flags `flags`
    /// needs: the size of the structure and the sizes of the scratch buffer
    /// of a build and of an update.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, when the device offers no acceleration
    /// structures or not the kind of geometry of the inputs, or when a CUDA
    /// device does not take their form: a micromap link without indices from a
    /// base above 0, or linear swept spheres in another mode than
    /// [`LinearSweptSpheresIndexingMode::Successive`] or with other end caps
    /// than [`LinearSweptSpheresEndCaps::Chained`]. Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the flags hold an unknown bit or
    /// both preferences, or when the inputs break a rule of
    /// [`CommandEncoder::build_acceleration_structure`] that concerns the
    /// inputs alone. Returns the error that slang-rhi reports for the query.
    pub fn acceleration_structure_sizes(
        &self,
        inputs: &AccelerationStructureBuildInputs<'_>,
        flags: AccelerationStructureBuildFlags,
    ) -> Result<AccelerationStructureSizes> {
        let operation = Operation::GetAccelerationStructureSizes;
        check_feature(
            self.info().acceleration_structures(),
            "AccelerationStructure",
            operation,
        )?;
        check_flags(flags, operation)?;
        let facts = InputFacts::of(inputs);
        check_supported(&facts, self.info(), operation)?;
        check_inputs(&facts, self.as_non_null(), operation)?;
        let raw = RawInputs::new(inputs, operation)?;
        self.sizes(&raw, flags, false, operation)
    }

    /// Asks slang-rhi for the sizes of a build of checked inputs.
    fn sizes(
        &self,
        raw: &RawInputs,
        flags: AccelerationStructureBuildFlags,
        update: bool,
        operation: Operation,
    ) -> Result<AccelerationStructureSizes> {
        let desc = raw.desc(flags, update)?;
        let device = self.as_ptr();
        let mut sizes = slang_rhi_sys::AccelerationStructureSizes::default();
        let result = guard::call("IDevice::getAccelerationStructureSizes", || {
            // SAFETY: `device` is live while `self` lives, `desc` names the
            // checked inputs of `raw`, whose buffers the caller borrows
            // through the call, and `sizes` is a live out-pointer.
            unsafe {
                IDevice::getAccelerationStructureSizes(device, &raw const desc, &raw mut sizes)
            }
        });
        error::check(operation, result, None)?;
        Ok(AccelerationStructureSizes {
            structure: sizes.accelerationStructureSize,
            build_scratch: sizes.scratchSize,
            update_scratch: sizes.updateScratchSize,
        })
    }

    /// Creates an acceleration structure of the kind `kind` and `size` bytes,
    /// with the build flags `flags`, which holds nothing until a build or a
    /// copy fills it.
    ///
    /// Take the size from [`Device::acceleration_structure_sizes`] for a
    /// build, or from a [`CompactedSizeQuery`] for a compacted copy. The
    /// destination of an update may have the size of its source, as
    /// [`AccelerationStructureBuildMode::Update`] describes.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, when the device offers no acceleration
    /// structures. Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the size is 0 or the flags hold
    /// an unknown bit or both preferences. Returns the error that slang-rhi
    /// reports for the creation.
    pub fn create_acceleration_structure(
        &self,
        kind: AccelerationStructureKind,
        size: u64,
        flags: AccelerationStructureBuildFlags,
    ) -> Result<AccelerationStructure> {
        let operation = Operation::CreateAccelerationStructure;
        check_feature(
            self.info().acceleration_structures(),
            "AccelerationStructure",
            operation,
        )?;
        if size == 0 {
            return Err(Error::invalid(
                operation,
                "the size of the acceleration structure is 0",
            ));
        }
        check_flags(flags, operation)?;
        let desc = slang_rhi_sys::AccelerationStructureDesc {
            kind: kind.to_raw(),
            size,
            flags: flags.to_raw(),
            ..slang_rhi_sys::AccelerationStructureDesc::default()
        };
        let device = self.as_ptr();
        let mut out: *mut IAccelerationStructure = ptr::null_mut();
        let result = guard::call("IDevice::createAccelerationStructure", || {
            // SAFETY: `device` is live while `self` lives, `desc` is a live
            // descriptor of a kind, a size above 0, and defined flags, and
            // `out` is a live out-pointer.
            unsafe { IDevice::createAccelerationStructure(device, &raw const desc, &raw mut out) }
        });
        error::check(operation, result, None)?;
        // SAFETY: the call succeeded, and slang-rhi returns the structure
        // with one reference added for the caller.
        let raw = unsafe { Owned::adopt(out) }.ok_or_else(|| Error::null(operation))?;
        Ok(AccelerationStructure {
            raw,
            device: self.clone(),
            kind,
            size,
            flags,
            state: SharedState::default(),
        })
    }

    /// Creates an instance buffer of `instances`, which a build of a
    /// top-level structure reads.
    ///
    /// The buffer is in [`MemoryType::DeviceLocal`] memory with the use
    /// [`BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT`], and holds one
    /// record for each instance, with the handle of its structure. Every
    /// structure of an instance is a bottom-level structure of the device
    /// that a submitted command buffer has built.
    ///
    /// The record has the layout that the device reads: 64 bytes on Vulkan
    /// and Direct3D 12, and the 80 bytes of the instance of OptiX on a device
    /// of the type [`DeviceType::Cuda`]. On CUDA, a structure gets its handle
    /// only when its build has run on the device, so the call first waits on
    /// the host until the queue of the device has run every command buffer
    /// that it received, which pauses the calling thread.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandEncoder::build_acceleration_structure`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, when the device offers no acceleration structures.
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the list is empty or has more than
    /// `u32::MAX` instances, or when an instance names a structure of another
    /// device, a top-level structure, or a structure that is not built, has an
    /// identifier or an offset of the hit group of 2^24 or more, flags with an
    /// unknown bit or with both
    /// [`AccelerationStructureInstanceFlags::FORCE_OPAQUE`] and
    /// [`AccelerationStructureInstanceFlags::NO_OPAQUE`], or a transform with
    /// a value that is not finite or whose first three columns have the
    /// determinant 0 in double precision. On CUDA, returns the error of the
    /// queue or of its wait, whose operation is [`Operation::GetQueue`] or
    /// [`Operation::WaitOnHost`]. Returns an error of kind
    /// [`ErrorKind::Failed`](crate::ErrorKind::Failed) when slang-rhi gives a
    /// structure the handle 0, and the error of the creation of the buffer,
    /// whose operation is [`Operation::CreateBuffer`].
    pub fn create_instance_buffer(
        &self,
        instances: &[AccelerationStructureInstanceDesc<'_>],
    ) -> Result<InstanceBuffer> {
        let operation = Operation::CreateInstanceBuffer;
        check_feature(
            self.info().acceleration_structures(),
            "AccelerationStructure",
            operation,
        )?;
        let count = u32::try_from(instances.len())
            .ok()
            .filter(|count| *count > 0)
            .ok_or_else(|| {
                Error::invalid(
                    operation,
                    format!("an instance buffer of {} instances", instances.len()),
                )
            })?;
        let device = self.as_non_null();
        check_instance_flags(instances.iter().map(|instance| instance.flags), self.info())?;
        for instance in instances {
            check_instance(
                &instance.structure.facts(),
                device,
                (
                    &instance.transform,
                    instance.id,
                    instance.hit_group_offset,
                    instance.flags,
                ),
            )?;
        }
        let layout = RecordLayout::of(self.info().device_type());
        let handles = layout.read_handles(
            || self.queue()?.wait_on_host(),
            || {
                instances
                    .iter()
                    .map(|instance| check_handle(instance.structure.handle(), operation))
                    .collect()
            },
        )?;
        let mut bytes = Vec::new();
        let mut structures: Vec<(u32, Named)> = Vec::new();
        for ((index, instance), handle) in (0..count).zip(instances).zip(handles) {
            layout.write(instance, handle, &mut bytes);
            let raw = instance.structure.as_non_null();
            if !structures
                .iter()
                .any(|(_, named)| named.structure.structure.as_non_null() == raw)
            {
                structures.push((index, layout.named(instance.structure.retained())));
            }
        }
        let desc = BufferDesc::new(
            u64::from(count) * u64::from(layout.size()),
            BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT,
        );
        let buffer = self.create_buffer(&desc, Some(&bytes))?;
        Ok(InstanceBuffer {
            buffer,
            count,
            layout,
            structures,
            handles: layout.handles(instances.iter().map(|instance| &instance.structure.state)),
        })
    }

    /// Creates a query of the compacted size of an acceleration structure.
    ///
    /// # Examples
    ///
    /// See the example of [`CompactedSizeQuery`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, when the device offers no acceleration
    /// structures, and the error that slang-rhi reports for the creation.
    pub fn create_compacted_size_query(&self) -> Result<CompactedSizeQuery> {
        let operation = Operation::CreateCompactedSizeQuery;
        check_feature(
            self.info().acceleration_structures(),
            "AccelerationStructure",
            operation,
        )?;
        // SAFETY: the device is live while `self` lives, it offers the query
        // by the check above, and the count is not 0.
        let raw = unsafe {
            create_pool(
                self.as_non_null(),
                QueryType::AccelerationStructureCompactedSize,
                1,
                operation,
            )
        }?;
        Ok(CompactedSizeQuery {
            raw,
            device: self.clone(),
            target: SharedTarget::default(),
        })
    }
}

impl CommandEncoder {
    /// Records the build or update `build` of an acceleration structure.
    ///
    /// The destination counts as built, with the shape and the flags of the
    /// build, once [`CommandQueue::submit`](crate::CommandQueue::submit) has
    /// received the command buffer, so a later command buffer may read it, and
    /// a later command of the same encoder may not. A structure that a build
    /// or a copy of the same encoder writes cannot be the source of an update
    /// or a bottom-level structure of an instance of the build, because
    /// slang-rhi orders no read of it after that write within one command
    /// buffer. [`CommandQueue::submit`](crate::CommandQueue::submit) refuses
    /// an update whose source was built, updated, or copied into after the
    /// update was recorded, so submit each update of a structure before
    /// recording the next.
    ///
    /// The crate asks slang-rhi for the sizes of the build, and checks that
    /// the destination and the scratch buffer hold them. For an update, the
    /// size of the source is enough for the destination, as
    /// [`AccelerationStructureBuildMode::Update`] describes. A build of
    /// instances passes the clones of the bottom-level structures of its
    /// [`InstanceBuffer`] to the destination at the submission, where they
    /// replace those of an earlier build, so the instance buffer and every
    /// handle of those structures may be dropped afterwards.
    ///
    /// On Vulkan, slang-rhi leaves out three orders between commands, and the
    /// crate refuses none of these uses:
    ///
    /// - It orders no two builds that share a scratch buffer, in one command
    ///   buffer or across submissions. Use a scratch buffer for a second
    ///   build only once the device has finished the first, such as after
    ///   [`CommandQueue::wait_on_host`](crate::CommandQueue::wait_on_host).
    /// - It orders no read after an update in place, neither a trace nor the
    ///   build of a top-level structure that names the updated one. Record
    ///   [`CommandEncoder::global_barrier`] after the update.
    /// - It orders no two builds of one command buffer into one destination,
    ///   so record them into two command buffers.
    ///
    /// # Examples
    ///
    /// This example builds a bottom-level structure of one triangle and a
    /// top-level structure of one instance of it, and binds the top-level
    /// structure to a kernel that declares
    /// `RaytracingAccelerationStructure scene;` and traces ray queries. It
    /// needs a GPU driver with ray tracing at run time, so it is compiled but
    /// not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{
    ///     AccelerationStructureBuildDesc, AccelerationStructureBuildFlags,
    ///     AccelerationStructureBuildInputTriangles, AccelerationStructureBuildInputs,
    ///     AccelerationStructureGeometryFlags, AccelerationStructureInstanceDesc,
    ///     AccelerationStructureKind, BufferDesc, BufferUsage, ComputePipeline, Device,
    ///     DeviceDesc,
    /// };
    ///
    /// fn trace(device: &Device, pipeline: &ComputePipeline) -> slang_rhi::Result<()> {
    ///     let queue = device.queue()?;
    ///     let vertices: Vec<u8> = [0.0_f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]
    ///         .iter()
    ///         .flat_map(|value| value.to_le_bytes())
    ///         .collect();
    ///     let vertices = device.create_buffer(
    ///         &BufferDesc::new(36, BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT),
    ///         Some(&vertices),
    ///     )?;
    ///     let geometry = [AccelerationStructureBuildInputTriangles::new(&vertices, 3)
    ///         .with_flags(AccelerationStructureGeometryFlags::OPAQUE)];
    ///     let inputs = AccelerationStructureBuildInputs::Triangles(&geometry);
    ///     let sizes = device
    ///         .acceleration_structure_sizes(&inputs, AccelerationStructureBuildFlags::empty())?;
    ///     let bottom = device.create_acceleration_structure(
    ///         AccelerationStructureKind::BottomLevel,
    ///         sizes.acceleration_structure_size(),
    ///         AccelerationStructureBuildFlags::empty(),
    ///     )?;
    ///     let scratch = device.create_buffer(
    ///         &BufferDesc::new(sizes.scratch_size(), BufferUsage::UNORDERED_ACCESS),
    ///         None,
    ///     )?;
    ///     let mut encoder = queue.create_command_encoder()?;
    ///     encoder.build_acceleration_structure(&AccelerationStructureBuildDesc::new(
    ///         &bottom, inputs, &scratch,
    ///     ))?;
    ///     queue.submit([encoder.finish()?])?;
    ///
    ///     let identity = [
    ///         [1.0, 0.0, 0.0, 0.0],
    ///         [0.0, 1.0, 0.0, 0.0],
    ///         [0.0, 0.0, 1.0, 0.0],
    ///     ];
    ///     let instances =
    ///         device.create_instance_buffer(&[AccelerationStructureInstanceDesc::new(
    ///             &bottom, identity,
    ///         )])?;
    ///     let inputs = AccelerationStructureBuildInputs::Instances {
    ///         buffer: &instances,
    ///         count: instances.count(),
    ///     };
    ///     let sizes = device
    ///         .acceleration_structure_sizes(&inputs, AccelerationStructureBuildFlags::empty())?;
    ///     let top = device.create_acceleration_structure(
    ///         AccelerationStructureKind::TopLevel,
    ///         sizes.acceleration_structure_size(),
    ///         AccelerationStructureBuildFlags::empty(),
    ///     )?;
    ///     let scratch = device.create_buffer(
    ///         &BufferDesc::new(sizes.scratch_size(), BufferUsage::UNORDERED_ACCESS),
    ///         None,
    ///     )?;
    ///     let mut encoder = queue.create_command_encoder()?;
    ///     encoder.build_acceleration_structure(&AccelerationStructureBuildDesc::new(
    ///         &top, inputs, &scratch,
    ///     ))?;
    ///     queue.submit([encoder.finish()?])?;
    ///     assert_eq!(
    ///         (top.kind(), top.size() > 0, top.flags()),
    ///         (
    ///             AccelerationStructureKind::TopLevel,
    ///             true,
    ///             AccelerationStructureBuildFlags::empty()
    ///         )
    ///     );
    ///
    ///     let mut encoder = queue.create_command_encoder()?;
    ///     encoder.compute_pass(|pass| {
    ///         pass.bind_pipeline(pipeline, |root| {
    ///             root.set_acceleration_structure(root.offset_of("scene")?, &top)
    ///         })?;
    ///         pass.dispatch([1, 1, 1])
    ///     })?;
    ///     queue.submit([encoder.finish()?])?;
    ///     queue.wait_on_host()
    /// }
    /// # let _ = (trace, Device::new(&DeviceDesc::new(GlobalSession::new()?)));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, when the device offers no acceleration
    /// structures or not the kind of geometry of the inputs, or when a CUDA
    /// device does not take their form: a micromap link without indices from a
    /// base above 0, or linear swept spheres in another mode than
    /// [`LinearSweptSpheresIndexingMode::Successive`] or with other end caps
    /// than [`LinearSweptSpheresEndCaps::Chained`]. Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before the build reaches slang-rhi, when one of these does not hold:
    ///
    /// - Every buffer, structure, instance buffer, and query belongs to the
    ///   device of the encoder.
    /// - The flags hold no unknown bit and not both preferences.
    /// - The inputs have at least one geometry, and each count is above 0.
    ///   The kind of the destination is top-level for instances and
    ///   bottom-level for every other input.
    /// - The geometry flags hold no unknown bit.
    /// - Each buffer of a geometry has the use
    ///   [`BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT`], and each
    ///   geometry fits its buffer. A stride is at least the size of one
    ///   element, and the stride and the offset are multiples of 4 for
    ///   vertices and spheres and of 8 for boxes. For triangles, an index
    ///   count is a multiple of 3
    ///   above 0, and the index buffer holds that many `u32` indices from
    ///   its start. Without indices, a vertex count is a multiple of 3.
    /// - The indices of linear swept spheres have a count above 0, which is a
    ///   multiple of 2 in the mode [`LinearSweptSpheresIndexingMode::List`],
    ///   and fit their buffer.
    /// - The micromap that a geometry links is built, and the usage of the link
    ///   is not empty, holds each pair of a subdivision level and a format
    ///   once, holds only pairs of the micromap, and has only counts above 0
    ///   and levels up to 12. Without indices, its sum is the number of
    ///   triangles, and the entries end within the micromap. With indices,
    ///   the sum is at most the number of triangles, and the index buffer
    ///   holds one `u32` for each triangle. The data of a link was created for
    ///   the number of triangles of the geometry.
    /// - The build reads at most the instances of its instance buffer.
    /// - The scratch buffer has the use [`BufferUsage::UNORDERED_ACCESS`] and
    ///   [`MemoryType::DeviceLocal`] memory, and is not a buffer of a geometry
    ///   of the build. It and the destination hold the sizes that
    ///   slang-rhi reports for the build. The destination of an update may
    ///   also have the size of the source.
    /// - For an update, the source is built, its build had
    ///   [`AccelerationStructureBuildFlags::ALLOW_UPDATE`] and the same flags,
    ///   the inputs have the shape of that build and link the same micromaps in
    ///   the same way, and the destination is the source or a structure of the
    ///   same kind. The indices of links and of linear swept spheres have the
    ///   same values as in that build when both come from host data, and an
    ///   update does not replace indices from host data with those of a raw
    ///   buffer, or the reverse. On CUDA, each instance has
    ///   the handle that [`AccelerationStructureBuildMode::Update`] asks for.
    /// - A query comes with
    ///   [`AccelerationStructureBuildFlags::ALLOW_COMPACTION`].
    /// - No build or copy of the encoder writes the source or a structure of
    ///   an instance.
    ///
    /// Returns the error that slang-rhi reports for the sizes, under the
    /// operation of the build.
    pub fn build_acceleration_structure(
        &mut self,
        build: &AccelerationStructureBuildDesc<'_>,
    ) -> Result<()> {
        let device = self.device();
        self.record_build(build, device.info(), |raw, update| {
            device.sizes(
                raw,
                build.flags,
                update,
                Operation::BuildAccelerationStructure,
            )
        })
    }

    /// Checks and records the build or update `build`, for a device that
    /// offers what `info` holds and whose sizes for the raw inputs of a build
    /// or, when its second argument is `true`, of an update `sizes` returns.
    fn record_build(
        &self,
        build: &AccelerationStructureBuildDesc<'_>,
        info: &DeviceInfo,
        sizes: impl FnOnce(&RawInputs, bool) -> Result<AccelerationStructureSizes>,
    ) -> Result<()> {
        let operation = Operation::BuildAccelerationStructure;
        let device = self.device();
        check_feature(
            info.acceleration_structures(),
            "AccelerationStructure",
            operation,
        )?;
        let source = match build.mode {
            AccelerationStructureBuildMode::Build => None,
            AccelerationStructureBuildMode::Update { source } => Some(source),
        };
        let facts = BuildFacts {
            destination: build.destination.facts(),
            scratch: Region::of(build.scratch),
            scratch_buffer: build.scratch.as_non_null(),
            input_buffers: build.inputs.buffers(),
            flags: build.flags,
            source: source.map(AccelerationStructure::facts),
            query: build.query.map(|query| query.device.as_non_null()),
            inputs: InputFacts::of(&build.inputs),
        };
        check_supported(&facts.inputs, info, operation)?;
        let shape = check_build(&facts, device.as_non_null(), &self.recording().borrow())?;
        let update = source.is_some();
        let raw = RawInputs::new(&build.inputs, operation)?;
        let sizes = sizes(&raw, update)?;
        check_sizes(
            build.destination.size,
            build.scratch.size(),
            &sizes,
            source.map(|source| source.size),
        )?;
        let desc = raw.desc(build.flags, update)?;
        let destination = build.destination.raw.as_ptr();
        let source_raw = source.map_or(ptr::null_mut(), |source| source.raw.as_ptr());
        let scratch = BufferOffsetPair {
            buffer: build.scratch.as_non_null().as_ptr(),
            offset: 0,
        };
        let query = build.query.map(|query| AccelerationStructureQueryDesc {
            queryType: QueryType::AccelerationStructureCompactedSize,
            queryPool: query.raw.as_ptr(),
            firstQueryIndex: 0,
        });
        let (query_count, query_desc) = query
            .as_ref()
            .map_or((0, ptr::null()), |query| (1, ptr::from_ref(query)));
        self.recording()
            .borrow_mut()
            .handles_mut()
            .overwrite(build.scratch.handles());
        let encoder = self.as_ptr();
        guard::call("ICommandEncoder::buildAccelerationStructure", || {
            // SAFETY: `encoder` is live while `self` lives and records no
            // pass, because every pass ends before its method returns.
            // `desc` names the checked inputs of `raw`, whose buffers `build`
            // borrows through the call, the destination and the source are
            // live structures of the device of the checked kinds and sizes,
            // `scratch` names the live scratch buffer of the checked size at
            // the offset 0, and `query_desc` is null or names the one query
            // of a live pool. slang-rhi keeps its own references to the
            // objects that the command names until the command buffer
            // completes.
            unsafe {
                ICommandEncoder::buildAccelerationStructure(
                    encoder,
                    &raw const desc,
                    destination,
                    source_raw,
                    &raw const scratch,
                    query_count,
                    query_desc,
                );
            }
        });
        let (bottom_levels, handles) = match build.inputs {
            AccelerationStructureBuildInputs::Instances { buffer, count } => (
                buffer.structures_of(count).cloned().collect(),
                buffer.handles.clone(),
            ),
            AccelerationStructureBuildInputs::Triangles(_)
            | AccelerationStructureBuildInputs::ProceduralPrimitives(_)
            | AccelerationStructureBuildInputs::Spheres(_)
            | AccelerationStructureBuildInputs::LinearSweptSpheres(_) => (Vec::new(), None),
        };
        let bottom_levels = BottomLevels::Read(bottom_levels);
        self.recording().borrow_mut().record(
            build.destination.as_non_null(),
            StateUpdate {
                state: Rc::clone(&build.destination.state),
                built: Built::new(shape.kept_after(build.flags), build.flags, handles),
                bottom_levels,
                query: build.query.map(|query| Rc::clone(&query.target)),
                source: source.map(|source| SourceRead::of(&source.state)),
            },
        );
        Ok(())
    }

    /// Records a copy of the acceleration structure `source` into
    /// `destination` in the mode `mode`.
    ///
    /// The source is built by a submitted command buffer and not written by a
    /// build or a copy of this encoder. A copy with
    /// [`AccelerationStructureCopyMode::Clone`] needs a destination at least
    /// as large as the source, and one with
    /// [`AccelerationStructureCopyMode::Compact`] needs a source whose build
    /// had [`AccelerationStructureBuildFlags::ALLOW_COMPACTION`] and whose
    /// compacted size a [`CompactedSizeQuery`] reported, and a destination of
    /// at least that size. Once
    /// [`CommandQueue::submit`](crate::CommandQueue::submit) has received the
    /// command buffer, the destination counts as built, with the shape and the
    /// flags of the source, and a top-level destination keeps the clones of
    /// the bottom-level structures that the source kept when the copy was
    /// recorded. A copy of a stale top-level structure is stale as well, as
    /// [`AccelerationStructure`] describes. The submission is refused when the
    /// source was built, updated, or copied into after the copy was recorded.
    ///
    /// # Examples
    ///
    /// See the example of [`CompactedSizeQuery`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, when the device offers no acceleration
    /// structures. Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when a structure belongs to another
    /// device, when the two are the same structure or of different kinds,
    /// when the source is not built or is written by this encoder, or when a
    /// condition of the mode does not hold.
    pub fn copy_acceleration_structure(
        &mut self,
        destination: &AccelerationStructure,
        source: &AccelerationStructure,
        mode: AccelerationStructureCopyMode,
    ) -> Result<()> {
        let operation = Operation::CopyAccelerationStructure;
        let device = self.device();
        check_feature(
            device.info().acceleration_structures(),
            "AccelerationStructure",
            operation,
        )?;
        let source_facts = source.facts();
        check_copy(
            &destination.facts(),
            &source_facts,
            mode,
            device.as_non_null(),
            &self.recording().borrow(),
        )?;
        let built = check_built(&source_facts, "the source", operation)?.clone();
        let encoder = self.as_ptr();
        let destination_raw = destination.raw.as_ptr();
        let source_raw = source.raw.as_ptr();
        let raw_mode = mode.to_raw();
        guard::call("ICommandEncoder::copyAccelerationStructure", || {
            // SAFETY: `encoder` is live while `self` lives and records no
            // pass, the two structures are distinct live structures of the
            // device and of one kind, the source is built, and the
            // destination holds the size that the mode needs by the checks
            // above. slang-rhi keeps its own references to both until the
            // command buffer completes.
            unsafe {
                ICommandEncoder::copyAccelerationStructure(
                    encoder,
                    destination_raw,
                    source_raw,
                    raw_mode,
                );
            }
        });
        let bottom_levels = BottomLevels::Copied(source.state.borrow().bottom_levels.clone());
        self.recording().borrow_mut().record(
            destination.as_non_null(),
            StateUpdate {
                state: Rc::clone(&destination.state),
                built,
                bottom_levels,
                query: None,
                source: Some(SourceRead::of(&source.state)),
            },
        );
        Ok(())
    }
}

#[cfg(test)]
#[cfg(feature = "cpu")]
mod ffi;

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::mem::offset_of;
    use std::ptr::NonNull;
    use std::rc::Rc;

    use slang_rhi_sys::{
        AccelerationStructureInstanceDescOptix, BufferOffsetPair, IAccelerationStructure, IBuffer,
        IDevice,
    };

    use super::{
        AabbFacts, AabbShape, AccelerationStructureBuildFlags, AccelerationStructureCopyMode,
        AccelerationStructureGeometryFlags, AccelerationStructureInstanceFlags,
        AccelerationStructureKind, AccelerationStructureSizes, BottomLevel, BottomLevels,
        BuildFacts, Built, InputFacts, InstanceHandles, InstanceRecord, QueryTarget, RecordLayout,
        Recording, Region, Retained, Shape, SharedState, SharedTarget, SourceRead, StateProbe,
        StateUpdate, StructureFacts, TriangleFacts, TriangleShape, check_bindable, check_build,
        check_copy, check_flags, check_handle, check_instance, check_reads, check_sizes,
        check_span, named_by, optix_record, record_compacted_size, write_optix_record,
    };
    use crate::ErrorKind;
    use crate::buffer::{BufferUsage, MemoryType};
    use crate::device::DeviceType;
    use crate::error::{Error, Operation};
    use crate::fake::{Event, FakeAccelerationStructure, Log};
    use crate::owned::Owned;
    use crate::ray_tracing::RayTracingPipelineFlags;

    fn assert_send_sync<T: Send + Sync + 'static>() {}

    #[test]
    fn the_value_types_of_acceleration_structures_are_send_and_sync() {
        assert_send_sync::<AccelerationStructureKind>();
        assert_send_sync::<AccelerationStructureBuildFlags>();
        assert_send_sync::<AccelerationStructureGeometryFlags>();
        assert_send_sync::<AccelerationStructureInstanceFlags>();
        assert_send_sync::<AccelerationStructureCopyMode>();
        assert_send_sync::<AccelerationStructureSizes>();
    }

    fn device(address: usize) -> NonNull<IDevice> {
        NonNull::new(std::ptr::without_provenance_mut(address)).expect("non-zero")
    }

    fn structure(address: usize) -> NonNull<IAccelerationStructure> {
        NonNull::new(std::ptr::without_provenance_mut(address)).expect("non-zero")
    }

    fn buffer(address: usize) -> NonNull<IBuffer> {
        NonNull::new(std::ptr::without_provenance_mut(address)).expect("non-zero")
    }

    fn triangle_shape() -> Shape {
        Shape::Triangles(vec![TriangleShape {
            vertex_count: 3,
            index_count: None,
            flags: AccelerationStructureGeometryFlags::OPAQUE,
            micromap: None,
        }])
    }

    fn facts(
        address: usize,
        kind: AccelerationStructureKind,
        built: Option<Built>,
    ) -> StructureFacts {
        StructureFacts {
            raw: structure(address),
            device: device(8),
            kind,
            size: 1024,
            built: built.map(Rc::new),
            compacted_size: None,
            bottom_levels: Vec::new(),
        }
    }

    fn built(shape: Shape, flags: AccelerationStructureBuildFlags) -> Built {
        Built::new(shape, flags, None)
    }

    fn region(size: u64) -> Region {
        Region {
            device: device(8),
            size,
            usage: BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT,
            memory: MemoryType::DeviceLocal,
        }
    }

    fn triangles(size: u64, offset: u64, stride: u32, count: u32) -> TriangleFacts {
        TriangleFacts {
            vertices: region(size),
            offset,
            stride,
            count,
            indices: None,
            flags: AccelerationStructureGeometryFlags::OPAQUE,
            micromap: None,
        }
    }

    /// Returns the result of the check of a build of a bottom-level structure
    /// from `inputs`, which updates the contents `source` in place when it is
    /// given.
    pub(super) fn check_bottom_level_build(
        inputs: InputFacts,
        source: Option<Shape>,
    ) -> crate::Result<Shape> {
        let flags = AccelerationStructureBuildFlags::ALLOW_UPDATE;
        let destination = facts(
            16,
            AccelerationStructureKind::BottomLevel,
            source.map(|shape| built(shape, flags)),
        );
        let mut build = build_of(inputs, destination.clone());
        build.flags = flags;
        build.source = destination.built.is_some().then_some(destination);
        check_build(&build, device(8), &Recording::default())
    }

    fn build_of(inputs: InputFacts, destination: StructureFacts) -> BuildFacts {
        BuildFacts {
            destination,
            scratch: Region {
                device: device(8),
                size: 4096,
                usage: BufferUsage::UNORDERED_ACCESS,
                memory: MemoryType::DeviceLocal,
            },
            scratch_buffer: buffer(64),
            input_buffers: vec![buffer(80), buffer(96)],
            flags: AccelerationStructureBuildFlags::empty(),
            source: None,
            query: None,
            inputs,
        }
    }

    fn bottom() -> StructureFacts {
        facts(16, AccelerationStructureKind::BottomLevel, None)
    }

    fn assert_invalid(result: crate::Result<impl std::fmt::Debug>, operation: Operation) {
        let error = result.expect_err("the check refuses it");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
        assert_eq!(error.operation(), operation, "{error}");
    }

    #[test]
    fn check_flags_refuses_both_preferences_and_unknown_bits() {
        check_flags(
            AccelerationStructureBuildFlags::ALLOW_UPDATE
                | AccelerationStructureBuildFlags::ALLOW_COMPACTION
                | AccelerationStructureBuildFlags::PREFER_FAST_TRACE,
            Operation::CreateAccelerationStructure,
        )
        .expect("defined flags");
        for flags in [
            AccelerationStructureBuildFlags::PREFER_FAST_TRACE
                | AccelerationStructureBuildFlags::PREFER_FAST_BUILD,
            AccelerationStructureBuildFlags::from_bits_retain(1 << 5),
            AccelerationStructureBuildFlags::from_bits_retain(u32::MAX),
        ] {
            assert_invalid(
                check_flags(flags, Operation::CreateAccelerationStructure),
                Operation::CreateAccelerationStructure,
            );
        }
    }

    #[test]
    fn each_flag_and_kind_has_the_value_of_the_header() {
        assert_eq!(
            AccelerationStructureBuildFlags::all().to_raw().0,
            slang_rhi_sys::AccelerationStructureBuildFlags::AllowUpdate.0
                | slang_rhi_sys::AccelerationStructureBuildFlags::AllowCompaction.0
                | slang_rhi_sys::AccelerationStructureBuildFlags::PreferFastTrace.0
                | slang_rhi_sys::AccelerationStructureBuildFlags::PreferFastBuild.0
                | slang_rhi_sys::AccelerationStructureBuildFlags::MinimizeMemory.0
        );
        assert_eq!(
            AccelerationStructureBuildFlags::MINIMIZE_MEMORY.to_raw(),
            slang_rhi_sys::AccelerationStructureBuildFlags::MinimizeMemory
        );
        assert_eq!(
            AccelerationStructureGeometryFlags::NO_DUPLICATE_ANY_HIT_INVOCATION.to_raw(),
            slang_rhi_sys::AccelerationStructureGeometryFlags::NoDuplicateAnyHitInvocation
        );
        assert_eq!(
            AccelerationStructureGeometryFlags::OPAQUE.to_raw(),
            slang_rhi_sys::AccelerationStructureGeometryFlags::Opaque
        );
        assert_eq!(
            AccelerationStructureInstanceFlags::NO_OPAQUE.bits(),
            slang_rhi_sys::AccelerationStructureInstanceFlags::NoOpaque.0
        );
        assert_eq!(
            AccelerationStructureInstanceFlags::TRIANGLE_FACING_CULL_DISABLE.bits(),
            slang_rhi_sys::AccelerationStructureInstanceFlags::TriangleFacingCullDisable.0
        );
        assert_eq!(
            AccelerationStructureKind::TopLevel.to_raw(),
            slang_rhi_sys::AccelerationStructureKind::TopLevel
        );
        assert_eq!(
            AccelerationStructureCopyMode::Compact.to_raw(),
            slang_rhi_sys::AccelerationStructureCopyMode::Compact
        );
    }

    #[test]
    fn check_span_accepts_the_last_element_at_the_end_and_refuses_overflow() {
        check_span(
            0,
            3,
            12,
            12,
            36,
            "vertices",
            Operation::BuildAccelerationStructure,
        )
        .expect("three vertices fill 36 bytes");
        check_span(
            4,
            2,
            16,
            12,
            32,
            "vertices",
            Operation::BuildAccelerationStructure,
        )
        .expect("the last vertex ends at 32");
        for (offset, count, stride, size) in [
            (0, 4, 12, 36),
            (4, 3, 12, 36),
            (u64::MAX, 1, 12, u64::MAX),
            (0, u32::MAX, u32::MAX, u64::MAX / 2),
        ] {
            assert_invalid(
                check_span(
                    offset,
                    count,
                    stride,
                    12,
                    size,
                    "vertices",
                    Operation::BuildAccelerationStructure,
                ),
                Operation::BuildAccelerationStructure,
            );
        }
    }

    #[test]
    fn check_build_returns_the_shape_of_valid_triangles_boxes_and_instances() {
        let recording = Recording::default();
        let shape = check_build(
            &build_of(
                InputFacts::Triangles(vec![triangles(36, 0, 12, 3)]),
                bottom(),
            ),
            device(8),
            &recording,
        )
        .expect("one triangle");
        assert_eq!(shape, triangle_shape());
        let mut indexed = triangles(48, 0, 16, 3);
        indexed.indices = Some((region(24), 6));
        let shape = check_build(
            &build_of(InputFacts::Triangles(vec![indexed]), bottom()),
            device(8),
            &recording,
        )
        .expect("indexed triangles");
        assert_eq!(
            shape,
            Shape::Triangles(vec![TriangleShape {
                vertex_count: 3,
                index_count: Some(6),
                flags: AccelerationStructureGeometryFlags::OPAQUE,
                micromap: None,
            }])
        );
        let boxes = AabbFacts {
            boxes: region(48),
            offset: 0,
            stride: 24,
            count: 2,
            flags: AccelerationStructureGeometryFlags::empty(),
        };
        let shape = check_build(
            &build_of(InputFacts::Aabbs(vec![boxes]), bottom()),
            device(8),
            &recording,
        )
        .expect("two boxes");
        assert_eq!(
            shape,
            Shape::Aabbs(vec![AabbShape {
                count: 2,
                flags: AccelerationStructureGeometryFlags::empty(),
            }])
        );
        let instances = InputFacts::Instances {
            device: device(8),
            available: 2,
            count: 2,
            bottom_levels: vec![structure(32)],
            handles: None,
        };
        let shape = check_build(
            &build_of(
                instances,
                facts(16, AccelerationStructureKind::TopLevel, None),
            ),
            device(8),
            &recording,
        )
        .expect("two instances");
        assert_eq!(shape, Shape::Instances(2));
    }

    #[test]
    fn check_build_refuses_each_invalid_input() {
        let recording = Recording::default();
        let with = |change: fn(&mut TriangleFacts)| {
            let mut facts = triangles(36, 0, 12, 3);
            change(&mut facts);
            InputFacts::Triangles(vec![facts])
        };
        let boxes = |stride, offset, count, size| {
            InputFacts::Aabbs(vec![AabbFacts {
                boxes: region(size),
                offset,
                stride,
                count,
                flags: AccelerationStructureGeometryFlags::empty(),
            }])
        };
        let cases = [
            (
                InputFacts::Triangles(Vec::new()),
                "the build has no geometry",
            ),
            (
                InputFacts::Triangles(vec![triangles(48, 0, 12, 4)]),
                "the vertex count 4 of a geometry without indices is not a multiple of 3",
            ),
            (
                InputFacts::Triangles(vec![triangles(36, 0, 12, 0)]),
                "a geometry has no vertices",
            ),
            (
                InputFacts::Triangles(vec![triangles(36, 0, 8, 3)]),
                "is less than the 12 bytes",
            ),
            (
                InputFacts::Triangles(vec![triangles(48, 0, 14, 3)]),
                "are not both multiples of 4",
            ),
            (
                InputFacts::Triangles(vec![triangles(48, 2, 12, 3)]),
                "are not both multiples of 4",
            ),
            (
                InputFacts::Triangles(vec![triangles(35, 0, 12, 3)]),
                "elements of the vertices",
            ),
            (InputFacts::Aabbs(Vec::new()), "the build has no geometry"),
            (
                with(|facts| facts.vertices.usage = BufferUsage::SHADER_RESOURCE),
                "the vertex buffer does not have the use",
            ),
            (
                with(|facts| facts.vertices.device = device(24)),
                "the vertex buffer belongs to another device",
            ),
            (
                with(|facts| {
                    facts.flags = AccelerationStructureGeometryFlags::from_bits_retain(1 << 4);
                }),
                "the geometry flags hold the unknown bits",
            ),
            (
                with(|facts| facts.indices = Some((region(16), 4))),
                "is not a multiple of 3 above 0",
            ),
            (
                with(|facts| facts.indices = Some((region(8), 0))),
                "is not a multiple of 3 above 0",
            ),
            (
                with(|facts| facts.indices = Some((region(8), 3))),
                "elements of the indices",
            ),
            (
                with(|facts| {
                    let mut indices = region(12);
                    indices.usage = BufferUsage::INDEX_BUFFER;
                    facts.indices = Some((indices, 3));
                }),
                "the index buffer does not have the use",
            ),
            (
                with(|facts| {
                    let mut indices = region(12);
                    indices.device = device(24);
                    facts.indices = Some((indices, 3));
                }),
                "the index buffer belongs to another device",
            ),
            (boxes(16, 0, 2, 48), "is less than the 24 bytes"),
            (boxes(24, 4, 2, 48), "are not both multiples of 8"),
            (boxes(24, 0, 3, 48), "elements of the boxes"),
            (boxes(24, 0, 0, 48), "a geometry has no boxes"),
        ];
        for (case, fragment) in cases {
            let error =
                check_build(&build_of(case, bottom()), device(8), &recording).expect_err(fragment);
            assert_invalid_with(&error, Operation::BuildAccelerationStructure, fragment);
        }
    }

    #[test]
    fn check_build_refuses_more_or_no_instances_and_an_instance_buffer_of_another_device() {
        let recording = Recording::default();
        let top = || facts(16, AccelerationStructureKind::TopLevel, None);
        for (available, count, buffer_device, fragment) in [
            (2, 3, device(8), "the build reads 3 instances"),
            (2, 0, device(8), "the build reads 0 instances"),
            (
                2,
                1,
                device(24),
                "the instance buffer belongs to another device",
            ),
        ] {
            let instances = InputFacts::Instances {
                device: buffer_device,
                available,
                count,
                bottom_levels: Vec::new(),
                handles: None,
            };
            let error = check_build(&build_of(instances, top()), device(8), &recording)
                .expect_err(fragment);
            assert_invalid_with(&error, Operation::BuildAccelerationStructure, fragment);
        }
    }

    /// Asserts that `error` has the kind `InvalidArgument`, the operation
    /// `operation`, and `fragment` in its text.
    fn assert_invalid_with(error: &Error, operation: Operation, fragment: &str) {
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
        assert_eq!(error.operation(), operation, "{error}");
        assert!(
            error.to_string().contains(fragment),
            "{error} lacks {fragment}"
        );
    }

    #[test]
    fn check_build_refuses_each_object_of_another_device_alone() {
        let recording = Recording::default();
        let operation = Operation::BuildAccelerationStructure;
        let one = || InputFacts::Triangles(vec![triangles(36, 0, 12, 3)]);
        let mut destination = build_of(one(), bottom());
        destination.destination.device = device(24);
        let mut scratch = build_of(one(), bottom());
        scratch.scratch.device = device(24);
        let mut query = build_of(one(), bottom());
        query.flags = AccelerationStructureBuildFlags::ALLOW_COMPACTION;
        query.query = Some(device(24));
        let mut source = build_of(one(), bottom());
        source.flags = AccelerationStructureBuildFlags::ALLOW_UPDATE;
        let mut other = facts(
            16,
            AccelerationStructureKind::BottomLevel,
            Some(built(
                triangle_shape(),
                AccelerationStructureBuildFlags::ALLOW_UPDATE,
            )),
        );
        other.device = device(24);
        source.source = Some(other);
        for (case, fragment) in [
            (destination, "the destination belongs to another device"),
            (scratch, "the scratch buffer belongs to another device"),
            (query, "the query belongs to another device"),
            (source, "the source belongs to another device"),
        ] {
            let error = check_build(&case, device(8), &recording).expect_err(fragment);
            assert_invalid_with(&error, operation, fragment);
        }
    }

    #[test]
    fn check_build_refuses_a_source_of_another_kind_than_a_distinct_destination() {
        let mut update = build_of(
            InputFacts::Triangles(vec![triangles(36, 0, 12, 3)]),
            bottom(),
        );
        update.flags = AccelerationStructureBuildFlags::ALLOW_UPDATE;
        update.destination.raw = structure(48);
        update.source = Some(facts(
            16,
            AccelerationStructureKind::TopLevel,
            Some(built(
                triangle_shape(),
                AccelerationStructureBuildFlags::ALLOW_UPDATE,
            )),
        ));
        let error =
            check_build(&update, device(8), &Recording::default()).expect_err("the kinds differ");
        assert_invalid_with(
            &error,
            Operation::BuildAccelerationStructure,
            "neither the source nor a structure of its kind",
        );
    }

    #[test]
    fn check_copy_refuses_a_destination_or_a_source_of_another_device_alone() {
        let source = facts(
            16,
            AccelerationStructureKind::BottomLevel,
            Some(built(
                triangle_shape(),
                AccelerationStructureBuildFlags::empty(),
            )),
        );
        let destination = facts(32, AccelerationStructureKind::BottomLevel, None);
        let mut foreign_destination = destination.clone();
        foreign_destination.device = device(24);
        let mut foreign_source = source.clone();
        foreign_source.device = device(24);
        for (destination, source, fragment) in [
            (
                &foreign_destination,
                &source,
                "the destination belongs to another device",
            ),
            (
                &destination,
                &foreign_source,
                "the source belongs to another device",
            ),
        ] {
            let error = check_copy(
                destination,
                source,
                AccelerationStructureCopyMode::Clone,
                device(8),
                &Recording::default(),
            )
            .expect_err(fragment);
            assert_invalid_with(&error, Operation::CopyAccelerationStructure, fragment);
        }
    }

    #[test]
    fn a_compacted_size_is_recorded_only_for_the_build_that_the_query_measured() {
        let state = SharedState::default();
        state.borrow_mut().generation = 3;
        let target = |generation| QueryTarget {
            state: Rc::downgrade(&state),
            generation,
        };
        record_compacted_size(&target(2), 64);
        assert_eq!(state.borrow().compacted_size, None, "a stale build");
        record_compacted_size(&target(3), 128);
        assert_eq!(state.borrow().compacted_size, Some(128), "the same build");
        let dropped = target(3);
        drop(state);
        record_compacted_size(&dropped, 256);
        assert!(dropped.state.upgrade().is_none());
    }

    #[test]
    fn check_build_refuses_a_wrong_kind_scratch_device_or_query() {
        let recording = Recording::default();
        let operation = Operation::BuildAccelerationStructure;
        let one = || InputFacts::Triangles(vec![triangles(36, 0, 12, 3)]);
        assert_invalid(
            check_build(
                &build_of(one(), facts(16, AccelerationStructureKind::TopLevel, None)),
                device(8),
                &recording,
            ),
            operation,
        );
        let mut facts_of = build_of(one(), bottom());
        facts_of.scratch.usage = BufferUsage::SHADER_RESOURCE;
        assert_invalid(check_build(&facts_of, device(8), &recording), operation);
        let mut facts_of = build_of(one(), bottom());
        facts_of.scratch.memory = MemoryType::Upload;
        assert_invalid(check_build(&facts_of, device(8), &recording), operation);
        let mut facts_of = build_of(one(), bottom());
        facts_of.scratch_buffer = buffer(96);
        let error = check_build(&facts_of, device(8), &recording)
            .expect_err("the scratch buffer is an input");
        assert_invalid_with(
            &error,
            operation,
            "the scratch buffer is also a buffer that the build reads",
        );
        let mut facts_of = build_of(one(), bottom());
        facts_of.query = Some(device(8));
        assert_invalid(check_build(&facts_of, device(8), &recording), operation);
        facts_of.flags = AccelerationStructureBuildFlags::ALLOW_COMPACTION;
        check_build(&facts_of, device(8), &recording).expect("the query has its flag");
        facts_of.query = Some(device(24));
        assert_invalid(check_build(&facts_of, device(8), &recording), operation);
        assert_invalid(
            check_build(&build_of(one(), bottom()), device(24), &recording),
            operation,
        );
    }

    #[test]
    fn check_build_takes_an_update_only_of_a_built_source_of_the_same_shape_and_flags() {
        let recording = Recording::default();
        let operation = Operation::BuildAccelerationStructure;
        let one = || InputFacts::Triangles(vec![triangles(36, 0, 12, 3)]);
        let update_of = |source: StructureFacts, flags: AccelerationStructureBuildFlags| {
            let mut facts_of = build_of(one(), bottom());
            facts_of.flags = flags;
            facts_of.source = Some(source);
            facts_of
        };
        let source = facts(
            16,
            AccelerationStructureKind::BottomLevel,
            Some(built(
                triangle_shape(),
                AccelerationStructureBuildFlags::ALLOW_UPDATE,
            )),
        );
        check_build(
            &update_of(
                source.clone(),
                AccelerationStructureBuildFlags::ALLOW_UPDATE,
            ),
            device(8),
            &recording,
        )
        .expect("an update in place");
        let mut elsewhere = update_of(
            source.clone(),
            AccelerationStructureBuildFlags::ALLOW_UPDATE,
        );
        elsewhere.destination.raw = structure(48);
        check_build(&elsewhere, device(8), &recording).expect("an update into another structure");
        let unbuilt = facts(16, AccelerationStructureKind::BottomLevel, None);
        let without_update = facts(
            16,
            AccelerationStructureKind::BottomLevel,
            Some(built(
                triangle_shape(),
                AccelerationStructureBuildFlags::empty(),
            )),
        );
        let other_shape = facts(
            16,
            AccelerationStructureKind::BottomLevel,
            Some(built(
                Shape::Triangles(vec![TriangleShape {
                    vertex_count: 6,
                    index_count: None,
                    flags: AccelerationStructureGeometryFlags::OPAQUE,
                    micromap: None,
                }]),
                AccelerationStructureBuildFlags::ALLOW_UPDATE,
            )),
        );
        for (source, flags) in [
            (unbuilt, AccelerationStructureBuildFlags::ALLOW_UPDATE),
            (
                without_update.clone(),
                AccelerationStructureBuildFlags::empty(),
            ),
            (
                source.clone(),
                AccelerationStructureBuildFlags::ALLOW_UPDATE
                    | AccelerationStructureBuildFlags::PREFER_FAST_TRACE,
            ),
            (other_shape, AccelerationStructureBuildFlags::ALLOW_UPDATE),
        ] {
            assert_invalid(
                check_build(&update_of(source, flags), device(8), &recording),
                operation,
            );
        }
        let mut written = Recording::default();
        written.written.push(structure(16));
        assert_invalid(
            check_build(
                &update_of(source, AccelerationStructureBuildFlags::ALLOW_UPDATE),
                device(8),
                &written,
            ),
            operation,
        );
    }

    /// Returns the result of the check of an update whose instances hold
    /// `handles`, of contents whose instances held `kept`.
    fn check_update_of_handles(
        kept: &InstanceHandles,
        handles: &InstanceHandles,
        count: u32,
    ) -> crate::Result<Shape> {
        let flags = AccelerationStructureBuildFlags::ALLOW_UPDATE;
        let contents = Built::new(Shape::Instances(count), flags, kept.clone());
        let top = facts(16, AccelerationStructureKind::TopLevel, Some(contents));
        let instances = InputFacts::Instances {
            device: device(8),
            available: 2,
            count,
            bottom_levels: Vec::new(),
            handles: handles.clone(),
        };
        let mut update = build_of(instances, top.clone());
        update.flags = flags;
        update.source = Some(top);
        check_build(&update, device(8), &Recording::default())
    }

    #[test]
    fn check_build_refuses_an_update_that_changes_the_handle_of_an_optix_instance() {
        let (first, second) = (SharedState::default(), SharedState::default());
        let optix = |states: [&SharedState; 2]| RecordLayout::Optix.handles(states.into_iter());
        let kept = optix([&first, &second]);
        let refused = |handles: &InstanceHandles, text| {
            let error =
                check_update_of_handles(&kept, handles, 2).expect_err("the handle has changed");
            assert_invalid_with(&error, Operation::BuildAccelerationStructure, text);
        };
        let other = "the instance 1 of the update names another bottom-level structure";
        let rebuilt = "the instance 1 of the update names a bottom-level structure that was built";

        check_update_of_handles(&kept, &optix([&first, &second]), 2).expect("the same handles");
        refused(&optix([&first, &first]), other);
        check_update_of_handles(&kept, &optix([&first, &first]), 1)
            .expect("the update reads the first instance only");
        read_of(&second, &second).apply();
        check_update_of_handles(&kept, &optix([&first, &second]), 2)
            .expect("an update in place keeps the handle");
        build_over(&second, Vec::new()).apply();
        refused(&optix([&first, &second]), rebuilt);
        let kept = optix([&first, &second]);
        copy_of(&first, &second).apply();
        check_update_of_handles(&kept, &optix([&first, &second]), 2)
            .expect_err("a copy may change the handle");
    }

    #[test]
    fn check_build_takes_an_update_that_changes_the_structures_of_standard_records() {
        let (first, second) = (SharedState::default(), SharedState::default());
        let standard = |state| RecordLayout::Standard.handles([state].into_iter());
        check_update_of_handles(&standard(&first), &standard(&second), 1)
            .expect("the record holds an address");
    }

    #[test]
    fn check_build_refuses_instances_of_a_structure_that_the_encoder_writes() {
        let mut recording = Recording::default();
        recording.written.push(structure(32));
        let instances = InputFacts::Instances {
            device: device(8),
            available: 1,
            count: 1,
            bottom_levels: vec![structure(32)],
            handles: None,
        };
        assert_invalid(
            check_build(
                &build_of(
                    instances,
                    facts(16, AccelerationStructureKind::TopLevel, None),
                ),
                device(8),
                &recording,
            ),
            Operation::BuildAccelerationStructure,
        );
    }

    #[test]
    fn check_sizes_compares_the_destination_and_the_scratch_of_the_mode() {
        let operation = Operation::BuildAccelerationStructure;
        let sizes = AccelerationStructureSizes {
            structure: 256,
            build_scratch: 128,
            update_scratch: 64,
        };
        check_sizes(256, 128, &sizes, None).expect("a build fits");
        for (destination, source) in [(256, 256), (256, 512), (100, 100), (256, 100)] {
            check_sizes(destination, 64, &sizes, Some(source)).expect("an update fits");
        }
        for (destination, scratch, source) in [
            (255, 128, None),
            (256, 127, None),
            (256, 63, Some(256)),
            (100, 63, Some(100)),
            (99, 64, Some(100)),
            (255, 64, Some(256)),
            (255, 64, Some(512)),
        ] {
            assert_invalid(check_sizes(destination, scratch, &sizes, source), operation);
        }
    }

    #[test]
    fn check_copy_checks_the_size_of_each_mode() {
        let recording = Recording::default();
        let operation = Operation::CopyAccelerationStructure;
        let mut source = facts(
            16,
            AccelerationStructureKind::BottomLevel,
            Some(built(
                triangle_shape(),
                AccelerationStructureBuildFlags::ALLOW_COMPACTION,
            )),
        );
        let destination = facts(32, AccelerationStructureKind::BottomLevel, None);
        check_copy(
            &destination,
            &source,
            AccelerationStructureCopyMode::Clone,
            device(8),
            &recording,
        )
        .expect("a clone of the same size");
        assert_invalid(
            check_copy(
                &destination,
                &source,
                AccelerationStructureCopyMode::Compact,
                device(8),
                &recording,
            ),
            operation,
        );
        source.compacted_size = Some(512);
        check_copy(
            &destination,
            &source,
            AccelerationStructureCopyMode::Compact,
            device(8),
            &recording,
        )
        .expect("a compacted copy");
        source.compacted_size = Some(2048);
        assert_invalid(
            check_copy(
                &destination,
                &source,
                AccelerationStructureCopyMode::Compact,
                device(8),
                &recording,
            ),
            operation,
        );
        let mut small = destination.clone();
        small.size = 1023;
        assert_invalid(
            check_copy(
                &small,
                &source,
                AccelerationStructureCopyMode::Clone,
                device(8),
                &recording,
            ),
            operation,
        );
    }

    #[test]
    fn check_copy_refuses_another_kind_the_same_structure_an_unbuilt_or_written_source_and_another_device()
     {
        let recording = Recording::default();
        let operation = Operation::CopyAccelerationStructure;
        let source = facts(
            16,
            AccelerationStructureKind::BottomLevel,
            Some(built(
                triangle_shape(),
                AccelerationStructureBuildFlags::ALLOW_COMPACTION,
            )),
        );
        let destination = facts(32, AccelerationStructureKind::BottomLevel, None);
        let top = facts(32, AccelerationStructureKind::TopLevel, None);
        assert_invalid(
            check_copy(
                &top,
                &source,
                AccelerationStructureCopyMode::Clone,
                device(8),
                &recording,
            ),
            operation,
        );
        assert_invalid(
            check_copy(
                &source,
                &source,
                AccelerationStructureCopyMode::Clone,
                device(8),
                &recording,
            ),
            operation,
        );
        let unbuilt = facts(16, AccelerationStructureKind::BottomLevel, None);
        assert_invalid(
            check_copy(
                &destination,
                &unbuilt,
                AccelerationStructureCopyMode::Clone,
                device(8),
                &recording,
            ),
            operation,
        );
        let uncompactable = facts(
            16,
            AccelerationStructureKind::BottomLevel,
            Some(built(
                triangle_shape(),
                AccelerationStructureBuildFlags::empty(),
            )),
        );
        let mut uncompactable = uncompactable;
        uncompactable.compacted_size = Some(16);
        assert_invalid(
            check_copy(
                &destination,
                &uncompactable,
                AccelerationStructureCopyMode::Compact,
                device(8),
                &recording,
            ),
            operation,
        );
        let mut written = Recording::default();
        written.written.push(structure(16));
        assert_invalid(
            check_copy(
                &destination,
                &source,
                AccelerationStructureCopyMode::Clone,
                device(8),
                &written,
            ),
            operation,
        );
        assert_invalid(
            check_copy(
                &destination,
                &source,
                AccelerationStructureCopyMode::Clone,
                device(24),
                &recording,
            ),
            operation,
        );
    }

    #[test]
    fn check_bindable_takes_only_a_built_top_level_structure_of_the_device() {
        let operation = Operation::SetAccelerationStructure;
        let recording = Recording::default();
        let mut top = facts(
            16,
            AccelerationStructureKind::TopLevel,
            Some(built(
                Shape::Instances(1),
                AccelerationStructureBuildFlags::empty(),
            )),
        );
        top.bottom_levels.push(structure(32));
        check_bindable(&top, device(8), &recording).expect("a built top-level structure");
        assert_invalid(check_bindable(&top, device(24), &recording), operation);
        let unbuilt = facts(16, AccelerationStructureKind::TopLevel, None);
        assert_invalid(check_bindable(&unbuilt, device(8), &recording), operation);
        let bottom_level = facts(
            16,
            AccelerationStructureKind::BottomLevel,
            Some(built(
                triangle_shape(),
                AccelerationStructureBuildFlags::empty(),
            )),
        );
        assert_invalid(
            check_bindable(&bottom_level, device(8), &recording),
            operation,
        );
        for (written, stale) in [(structure(16), false), (structure(32), true)] {
            let mut recording = Recording::default();
            recording.written.push(written);
            let result = check_bindable(&top, device(8), &recording);
            let text = result
                .as_ref()
                .map_or_else(ToString::to_string, |()| String::new());
            assert!(text.contains("submit that command buffer first"), "{text}");
            assert_eq!(
                text.contains("update or build the top-level structure"),
                stale,
                "{text}"
            );
            assert_invalid(result, operation);
        }
    }

    #[test]
    fn each_shape_needs_the_pipeline_flag_of_its_geometry() {
        for shape in [triangle_shape(), Shape::Aabbs(Vec::new())] {
            assert_eq!(shape.needed_flags(), RayTracingPipelineFlags::empty());
        }
        for (shape, flag) in [
            (Shape::Spheres(Vec::new()), RayTracingPipelineFlags::SPHERES),
            (
                Shape::SweptSpheres(Vec::new()),
                RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES,
            ),
        ] {
            assert_eq!(shape.needed_flags(), flag);
            assert_eq!(shape.kind(), AccelerationStructureKind::BottomLevel);
        }
    }

    #[test]
    fn check_instance_refuses_each_invalid_field() {
        let operation = Operation::CreateInstanceBuffer;
        let identity = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ];
        let bottom_level = facts(
            16,
            AccelerationStructureKind::BottomLevel,
            Some(built(
                triangle_shape(),
                AccelerationStructureBuildFlags::empty(),
            )),
        );
        check_instance(
            &bottom_level,
            device(8),
            (
                &identity,
                (1 << 24) - 1,
                (1 << 24) - 1,
                AccelerationStructureInstanceFlags::all()
                    - AccelerationStructureInstanceFlags::NO_OPAQUE,
            ),
        )
        .expect("the largest values fit");
        for scale in [f32::from_bits(1), f32::MAX, -1.0] {
            let scaled = identity.map(|row| row.map(|value| value * scale));
            check_instance(
                &bottom_level,
                device(8),
                (&scaled, 0, 0, AccelerationStructureInstanceFlags::empty()),
            )
            .expect("a scale has an inverse");
        }
        let mut flat = identity;
        flat[1][1] = 0.0;
        let dependent = [
            [1.0, 2.0, 3.0, 0.0],
            [2.0, 4.0, 6.0, 0.0],
            [0.0, 1.0, 5.0, 0.0],
        ];
        let mut nan = identity;
        nan[1][3] = f32::NAN;
        let mut infinite = identity;
        infinite[2][0] = f32::INFINITY;
        for (transform, id, offset, flags) in [
            (
                identity,
                1 << 24,
                0,
                AccelerationStructureInstanceFlags::empty(),
            ),
            (
                identity,
                0,
                1 << 24,
                AccelerationStructureInstanceFlags::empty(),
            ),
            (
                identity,
                0,
                0,
                AccelerationStructureInstanceFlags::from_bits_retain(1 << 5),
            ),
            (
                identity,
                0,
                0,
                AccelerationStructureInstanceFlags::FORCE_OPAQUE
                    | AccelerationStructureInstanceFlags::NO_OPAQUE,
            ),
            (flat, 0, 0, AccelerationStructureInstanceFlags::empty()),
            (dependent, 0, 0, AccelerationStructureInstanceFlags::empty()),
            (nan, 0, 0, AccelerationStructureInstanceFlags::empty()),
            (infinite, 0, 0, AccelerationStructureInstanceFlags::empty()),
        ] {
            assert_invalid(
                check_instance(&bottom_level, device(8), (&transform, id, offset, flags)),
                operation,
            );
        }
        let instance = (&identity, 0, 0, AccelerationStructureInstanceFlags::empty());
        assert_invalid(
            check_instance(&bottom_level, device(24), instance),
            operation,
        );
        let unbuilt = facts(16, AccelerationStructureKind::BottomLevel, None);
        assert_invalid(check_instance(&unbuilt, device(8), instance), operation);
        let top = facts(
            16,
            AccelerationStructureKind::TopLevel,
            Some(built(
                Shape::Instances(1),
                AccelerationStructureBuildFlags::empty(),
            )),
        );
        assert_invalid(check_instance(&top, device(8), instance), operation);
    }

    #[test]
    fn the_instance_record_has_the_layout_of_both_graphics_apis() {
        assert_eq!(size_of::<InstanceRecord>(), 64);
        assert_eq!(align_of::<InstanceRecord>(), 8);
        assert_eq!(offset_of!(InstanceRecord, transform), 0);
        assert_eq!(offset_of!(InstanceRecord, id_and_mask), 48);
        assert_eq!(offset_of!(InstanceRecord, hit_group_and_flags), 52);
        assert_eq!(offset_of!(InstanceRecord, handle), 56);
    }

    #[test]
    fn the_instance_record_packs_each_field_into_its_bits_and_bytes() {
        let transform = [
            [1.0, 2.0, 3.0, 4.0],
            [5.0, 6.0, 7.0, 8.0],
            [9.0, 10.0, 11.0, 12.0],
        ];
        let record = InstanceRecord::new(
            transform,
            0x00AB_CDEF,
            0x5A,
            0x0012_3456,
            AccelerationStructureInstanceFlags::FORCE_OPAQUE
                | AccelerationStructureInstanceFlags::TRIANGLE_FACING_CULL_DISABLE,
            0x0102_0304_0506_0708,
        );
        assert_eq!(record.id_and_mask, 0x5AAB_CDEF);
        assert_eq!(record.hit_group_and_flags, 0x0512_3456);
        let mut bytes = Vec::new();
        record.write(&mut bytes);
        assert_eq!(bytes.len(), 64);
        for (position, value) in transform.iter().flatten().enumerate() {
            let start = position * 4;
            assert_eq!(bytes[start..start + 4], value.to_ne_bytes(), "{position}");
        }
        assert_eq!(bytes[48..52], 0x5AAB_CDEF_u32.to_ne_bytes());
        assert_eq!(bytes[52..56], 0x0512_3456_u32.to_ne_bytes());
        assert_eq!(bytes[56..64], 0x0102_0304_0506_0708_u64.to_ne_bytes());
    }

    #[test]
    fn the_optix_instance_record_has_the_layout_of_the_instance_of_optix() {
        assert_eq!(size_of::<AccelerationStructureInstanceDescOptix>(), 80);
        assert_eq!(align_of::<AccelerationStructureInstanceDescOptix>(), 8);
        assert_eq!(
            offset_of!(AccelerationStructureInstanceDescOptix, transform),
            0
        );
        assert_eq!(
            offset_of!(AccelerationStructureInstanceDescOptix, instanceId),
            48
        );
        assert_eq!(
            offset_of!(AccelerationStructureInstanceDescOptix, sbtOffset),
            52
        );
        assert_eq!(
            offset_of!(AccelerationStructureInstanceDescOptix, visibilityMask),
            56
        );
        assert_eq!(
            offset_of!(AccelerationStructureInstanceDescOptix, flags),
            60
        );
        assert_eq!(
            offset_of!(AccelerationStructureInstanceDescOptix, traversableHandle),
            64
        );
        assert_eq!(offset_of!(AccelerationStructureInstanceDescOptix, pad), 72);
    }

    #[test]
    fn the_optix_instance_record_writes_each_field_into_its_bytes() {
        let transform = [
            [1.0, 2.0, 3.0, 4.0],
            [5.0, 6.0, 7.0, 8.0],
            [9.0, 10.0, 11.0, 12.0],
        ];
        let record = optix_record(
            transform,
            0x00AB_CDEF,
            0x5A,
            0x0012_3456,
            AccelerationStructureInstanceFlags::FORCE_OPAQUE
                | AccelerationStructureInstanceFlags::TRIANGLE_FACING_CULL_DISABLE,
            0x0102_0304_0506_0708,
        );
        let mut bytes = Vec::new();
        write_optix_record(&record, &mut bytes);
        assert_eq!(bytes.len(), 80);
        for (position, value) in transform.iter().flatten().enumerate() {
            let start = position * 4;
            assert_eq!(bytes[start..start + 4], value.to_ne_bytes(), "{position}");
        }
        assert_eq!(bytes[48..52], 0x00AB_CDEF_u32.to_ne_bytes());
        assert_eq!(bytes[52..56], 0x0012_3456_u32.to_ne_bytes());
        assert_eq!(bytes[56..60], 0x5A_u32.to_ne_bytes());
        assert_eq!(bytes[60..64], 0b101_u32.to_ne_bytes());
        assert_eq!(bytes[64..72], 0x0102_0304_0506_0708_u64.to_ne_bytes());
        assert_eq!(bytes[72..80], [0; 8]);
    }

    #[test]
    fn each_instance_flag_has_the_bit_of_the_optix_flag_with_its_effect() {
        let optix = [
            (
                AccelerationStructureInstanceFlags::TRIANGLE_FACING_CULL_DISABLE,
                1,
                "DISABLE_TRIANGLE_FACE_CULLING",
            ),
            (
                AccelerationStructureInstanceFlags::TRIANGLE_FRONT_COUNTER_CLOCKWISE,
                2,
                "FLIP_TRIANGLE_FACING",
            ),
            (
                AccelerationStructureInstanceFlags::FORCE_OPAQUE,
                4,
                "DISABLE_ANYHIT",
            ),
            (
                AccelerationStructureInstanceFlags::NO_OPAQUE,
                8,
                "ENFORCE_ANYHIT",
            ),
            (
                AccelerationStructureInstanceFlags::FORCE_OPACITY_MICROMAP_2_STATE,
                16,
                "FORCE_OPACITY_MICROMAP_2_STATE",
            ),
        ];
        for (flag, bit, name) in optix {
            let record = optix_record([[0.0; 4]; 3], 0, 0, 0, flag, 1);
            assert_eq!(
                record.flags, bit,
                "{flag:?} against OPTIX_INSTANCE_FLAG_{name}"
            );
        }
    }

    #[test]
    fn a_cuda_device_reads_the_optix_record_and_every_other_device_the_standard_one() {
        assert_eq!(RecordLayout::of(DeviceType::Cuda), RecordLayout::Optix);
        assert_eq!(RecordLayout::Optix.size(), 80);
        assert_eq!(RecordLayout::Standard.size(), 64);
        for device_type in [
            DeviceType::Default,
            DeviceType::D3d12,
            DeviceType::Vulkan,
            DeviceType::Cpu,
        ] {
            assert_eq!(
                RecordLayout::of(device_type),
                RecordLayout::Standard,
                "{device_type:?}"
            );
        }
    }

    #[test]
    fn a_build_of_instances_passes_the_stride_of_the_record_layout_of_its_buffer() {
        for (layout, stride) in [(RecordLayout::Standard, 64), (RecordLayout::Optix, 80)] {
            let buffer = BufferOffsetPair {
                buffer: std::ptr::null_mut(),
                offset: 0,
            };
            let input = layout.instances_input(buffer, 3);
            assert_eq!(input.instanceStride, stride, "{layout:?}");
            assert_eq!(input.instanceCount, 3, "{layout:?}");
        }
    }

    #[test]
    fn the_optix_layout_waits_before_it_reads_the_handles_and_stops_on_a_failed_wait() {
        let steps = RefCell::new(Vec::new());
        let wait = || {
            steps.borrow_mut().push("wait");
            Ok(())
        };
        let read = || {
            steps.borrow_mut().push("read");
            Ok(vec![7, 9])
        };
        let handles = RecordLayout::Optix
            .read_handles(wait, read)
            .expect("the handles");
        assert_eq!(handles, [7, 9]);
        assert_eq!(steps.take(), ["wait", "read"]);

        RecordLayout::Standard
            .read_handles(wait, read)
            .expect("the handles");
        assert_eq!(steps.take(), ["read"]);

        let error = RecordLayout::Optix
            .read_handles(
                || Err(Error::failed(Operation::WaitOnHost, "the queue failed")),
                read,
            )
            .expect_err("the wait fails");
        assert_eq!(error.operation(), Operation::WaitOnHost);
        assert_eq!(error.kind(), ErrorKind::Failed);
        assert_eq!(steps.take(), Vec::<&str>::new());
    }

    #[test]
    fn a_handle_of_0_fails_and_any_other_handle_passes() {
        let operation = Operation::CreateInstanceBuffer;
        assert_eq!(check_handle(7, operation).expect("a handle"), 7);
        let error = check_handle(0, operation).expect_err("no handle");
        assert_eq!(error.kind(), ErrorKind::Failed);
        assert_eq!(error.operation(), operation);
    }

    fn owned(log: &Log, name: &'static str) -> Owned<IAccelerationStructure> {
        let raw = FakeAccelerationStructure::create(log, name);
        // SAFETY: the new fake structure carries one reference, which `adopt`
        // takes.
        unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null")
    }

    /// Returns a new structure of its own state, which no command has built.
    fn kept(log: &Log, name: &'static str) -> Retained {
        Retained::of(owned(log, name))
    }

    fn update(
        state: &SharedState,
        bottom_levels: Vec<Retained>,
        query: Option<SharedTarget>,
    ) -> StateUpdate {
        StateUpdate {
            state: Rc::clone(state),
            built: built(
                Shape::Instances(1),
                AccelerationStructureBuildFlags::ALLOW_COMPACTION,
            ),
            bottom_levels: read_by(RecordLayout::Standard, bottom_levels),
            query,
            source: None,
        }
    }

    /// Returns what a build reads of instances of `structures`, whose records
    /// were written now in `layout`.
    fn read_by(layout: RecordLayout, structures: Vec<Retained>) -> BottomLevels {
        BottomLevels::Read(
            structures
                .into_iter()
                .map(|structure| layout.named(structure))
                .collect(),
        )
    }

    /// Returns a recording of a command that writes `destination` and reads
    /// the contents that `source` has now.
    fn read_of(source: &SharedState, destination: &SharedState) -> Recording {
        let mut recording = Recording::default();
        recording.record(
            structure(64),
            StateUpdate {
                source: Some(SourceRead::of(source)),
                ..update(destination, Vec::new(), None)
            },
        );
        recording
    }

    /// Returns a recording of a build of the structure of `state` over
    /// `bottom_levels`.
    fn build_over(state: &SharedState, bottom_levels: Vec<Retained>) -> Recording {
        let mut recording = Recording::default();
        recording.record(structure(48), update(state, bottom_levels, None));
        recording
    }

    #[test]
    fn check_reads_refuses_a_source_that_an_earlier_command_buffer_changed() {
        let source = SharedState::default();
        let destination = SharedState::default();
        let stale = "the source of an update or a copy";

        let copy = read_of(&source, &destination);
        check_reads(std::slice::from_ref(&copy)).expect("the source is unchanged");
        build_over(&source, Vec::new()).apply();
        let error = check_reads(&[copy]).expect_err("an earlier submission changed the source");
        assert_invalid_with(&error, Operation::Submit, stale);

        let copy = read_of(&source, &destination);
        let error = check_reads(&[build_over(&source, Vec::new()), copy])
            .expect_err("the same submission changes the source first");
        assert_invalid_with(&error, Operation::Submit, stale);

        let error = check_reads(&[read_of(&source, &source), read_of(&source, &source)])
            .expect_err("the first update in place changes the source of the second");
        assert_invalid_with(&error, Operation::Submit, stale);
    }

    #[test]
    fn check_reads_accepts_a_source_that_only_a_later_command_changes() {
        let source = SharedState::default();
        let destination = SharedState::default();
        check_reads(&[
            read_of(&source, &destination),
            build_over(&source, Vec::new()),
        ])
        .expect("a later command buffer changes the source");
        let mut one = read_of(&source, &destination);
        one.record(structure(48), update(&source, Vec::new(), None));
        check_reads(&[one]).expect("a later command of the same buffer changes the source");
        check_reads(&[
            build_over(&destination, Vec::new()),
            read_of(&source, &destination),
        ])
        .expect("a change of the destination leaves the source as it is");
    }

    /// Returns a recording of a copy of the structure of `source` into that
    /// of `destination`.
    fn copy_of(source: &SharedState, destination: &SharedState) -> Recording {
        let mut recording = Recording::default();
        recording.record(
            structure(64),
            StateUpdate {
                bottom_levels: BottomLevels::Copied(source.borrow().bottom_levels.clone()),
                source: Some(SourceRead::of(source)),
                ..update(destination, Vec::new(), None)
            },
        );
        recording
    }

    /// Returns a recording of a pass that binds `structure`.
    fn bind(structure: &Retained) -> Recording {
        let mut recording = Recording::default();
        recording.retain(structure.clone(), Some(RayTracingPipelineFlags::empty()));
        recording
    }

    fn assert_stale(recordings: &[Recording]) {
        let error = check_reads(recordings).expect_err("the bound structure is stale");
        assert_invalid_with(
            &error,
            Operation::Submit,
            "is stale, because a bottom-level structure that it names",
        );
    }

    #[test]
    fn check_reads_refuses_a_bound_structure_after_a_change_of_what_it_names() {
        let log = Log::new();
        let (bottom, top) = (kept(&log, "bottom"), kept(&log, "top"));
        let change = || build_over(&bottom.state, Vec::new());
        let build = || build_over(&top.state, vec![bottom.clone()]);
        change().apply();
        build().apply();
        check_reads(&[bind(&top)]).expect("nothing has changed");

        assert_stale(&[change(), bind(&top)]);
        check_reads(&[bind(&top), change()]).expect("a later command buffer changes it");
        change().apply();
        assert_stale(&[bind(&top)]);
        check_reads(&[build(), bind(&top)]).expect("the same submission builds it again");
        check_reads(&[build_over(&top.state, Vec::new()), bind(&top)])
            .expect("the same submission drops the changed structure from the bound one");
        build().apply();
        check_reads(&[bind(&top)]).expect("an earlier submission built it again");
    }

    #[test]
    fn check_reads_counts_the_changes_of_one_submission_in_the_order_of_the_commands() {
        let log = Log::new();
        let (bottom, top) = (kept(&log, "bottom"), kept(&log, "top"));
        let change = || build_over(&bottom.state, Vec::new());
        let build = || build_over(&top.state, vec![bottom.clone()]);
        change().apply();
        build().apply();

        check_reads(&[change(), build(), bind(&top)]).expect("the build follows the change");
        assert_stale(&[build(), change(), bind(&top)]);
        assert_stale(&[change(), build(), bind(&top), change(), bind(&top)]);
        check_reads(&[change(), build(), change(), build(), bind(&top)])
            .expect("each build follows a change");
        for _ in 0..3 {
            let frame = [change(), build(), bind(&top)];
            check_reads(&frame).expect("a frame of one submission");
            frame.into_iter().for_each(Recording::apply);
            for recording in [change(), build(), bind(&top)] {
                check_reads(std::slice::from_ref(&recording)).expect("a frame of three");
                recording.apply();
            }
        }
    }

    #[test]
    fn check_reads_checks_a_binding_at_its_place_in_its_command_buffer() {
        let log = Log::new();
        let (bottom, top) = (kept(&log, "bottom"), kept(&log, "top"));
        build_over(&top.state, vec![bottom.clone()]).apply();
        let write = |recording: &mut Recording| {
            recording.record(structure(16), update(&bottom.state, Vec::new(), None));
        };

        let mut before = bind(&top);
        write(&mut before);
        check_reads(std::slice::from_ref(&before)).expect("the write follows the binding");
        before.retain(top.clone(), None);
        assert_stale(&[before]);
    }

    #[test]
    fn check_entry_refuses_a_structure_after_a_write_of_it_or_of_one_that_it_names() {
        let log = Log::new();
        let (bottom, top) = (kept(&log, "bottom"), kept(&log, "top"));
        let other = kept(&log, "other");
        build_over(&top.state, vec![bottom.clone()]).apply();
        let operation = Operation::BeginRayTracingPass;
        let after_write = |written: &Retained| {
            let mut recording = Recording::default();
            recording.record(
                written.structure.as_non_null(),
                update(&written.state, Vec::new(), None),
            );
            recording.check_entry(&top, operation)
        };
        after_write(&other).expect("the entry does not name it");
        let error = after_write(&top).expect_err("the entry is written");
        assert_invalid_with(
            &error,
            operation,
            "an acceleration structure of an attached resource table is written",
        );
        let error = after_write(&bottom).expect_err("what the entry names is written");
        assert_invalid_with(&error, operation, "a bottom-level structure that an");
    }

    #[test]
    fn check_reads_refuses_a_copy_of_a_stale_structure_and_of_one_that_goes_stale() {
        let log = Log::new();
        let (bottom, top) = (kept(&log, "bottom"), kept(&log, "top"));
        let copy = kept(&log, "copy");
        let change = || build_over(&bottom.state, Vec::new());
        let copied = || copy_of(&top.state, &copy.state);
        build_over(&top.state, vec![bottom.clone()]).apply();

        check_reads(&[copied(), bind(&copy)]).expect("the source is not stale");
        assert_stale(&[change(), copied(), bind(&copy)]);
        assert_stale(&[copied(), change(), bind(&copy)]);
        copied().apply();
        check_reads(&[bind(&copy)]).expect("neither the source nor the copy is stale");
        change().apply();
        assert_stale(&[bind(&copy)]);
        copied().apply();
        assert_stale(&[bind(&copy)]);
        build_over(&top.state, vec![bottom.clone()]).apply();
        assert_stale(&[bind(&copy)]);
        copied().apply();
        check_reads(&[bind(&copy)]).expect("the copy has the contents of the new build");
    }

    /// Returns a recording of a trace of `structure` by a pipeline of the
    /// flags `flags`.
    fn trace(structure: &Retained, flags: RayTracingPipelineFlags) -> Recording {
        let mut recording = Recording::default();
        recording.retain(structure.clone(), Some(flags));
        recording.mark_traced(0..1);
        recording
    }

    #[test]
    fn check_reads_checks_the_flags_only_of_traced_bindings_and_staleness_of_all() {
        const NONE: RayTracingPipelineFlags = RayTracingPipelineFlags::empty();
        let log = Log::new();
        let (bottom, top) = (kept(&log, "bottom"), StateProbe::default());
        let top_level = top.retained(owned(&log, "top"));
        top.build_with(
            RayTracingPipelineFlags::SPHERES,
            std::slice::from_ref(&bottom),
        )
        .apply();
        let untraced = || {
            let mut recording = Recording::default();
            recording.retain(top_level.clone(), Some(NONE));
            recording
        };
        check_reads(&[untraced()]).expect("no dispatch traces the structure");

        let mut second = untraced();
        second.retain(kept(&log, "plain"), Some(NONE));
        assert_eq!(second.bindings(), 2);
        second.mark_traced(1..2);
        check_reads(std::slice::from_ref(&second))
            .expect("the dispatch traces the other structure");
        second.mark_traced(0..1);
        assert_lacks(&[second], "SPHERES");

        build_over(&bottom.state, Vec::new()).apply();
        assert_stale(&[untraced()]);
    }

    /// Checks that the submission of `recordings` is refused for exactly the
    /// missing pipeline flags `missing`.
    fn assert_lacks(recordings: &[Recording], missing: &str) {
        let error = check_reads(recordings).expect_err("the pipeline lacks a flag");
        assert_invalid_with(
            &error,
            Operation::Submit,
            &format!("need the ray tracing pipeline flags {missing}, which"),
        );
    }

    #[test]
    fn check_reads_refuses_a_pipeline_without_a_flag_that_the_traced_contents_need() {
        const NONE: RayTracingPipelineFlags = RayTracingPipelineFlags::empty();
        const SPHERES: RayTracingPipelineFlags = RayTracingPipelineFlags::SPHERES;
        const STRANDS: RayTracingPipelineFlags = RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES;
        let log = Log::new();
        let (bottom, top) = (StateProbe::default(), StateProbe::default());
        let bottom_level = bottom.retained(owned(&log, "bottom"));
        let plain = kept(&log, "plain");
        let top_level = top.retained(owned(&log, "top"));
        let names = [plain, bottom_level.clone()];
        let build_bottom = |flags| bottom.build_with(flags, &[]);
        let build_top = |flags| top.build_with(flags, &names);

        check_reads(&[build_top(NONE), trace(&top_level, NONE)]).expect("no contents need a flag");
        assert_lacks(
            &[
                build_bottom(SPHERES),
                build_top(NONE),
                trace(&top_level, NONE),
            ],
            "SPHERES",
        );
        assert_lacks(
            &[build_top(STRANDS), trace(&top_level, SPHERES)],
            "LINEAR_SWEPT_SPHERES",
        );
        build_bottom(SPHERES).apply();
        build_top(STRANDS).apply();
        assert_lacks(&[trace(&top_level, NONE)], "SPHERES | LINEAR_SWEPT_SPHERES");
        assert_lacks(&[trace(&top_level, STRANDS)], "SPHERES");
        assert_lacks(&[trace(&top_level, SPHERES)], "LINEAR_SWEPT_SPHERES");
        check_reads(&[trace(&top_level, SPHERES | STRANDS)]).expect("the pipeline has both");
        check_reads(&[trace(&top_level, RayTracingPipelineFlags::all())])
            .expect("the pipeline has more flags than the contents need");
        let mut query = Recording::default();
        query.retain(top_level.clone(), None);
        check_reads(&[query]).expect("a ray query needs no flag");

        check_reads(&[build_bottom(NONE), build_top(NONE), trace(&top_level, NONE)])
            .expect("the same submission replaces the contents that need a flag");
        assert_lacks(
            &[trace(&top_level, SPHERES), build_top(NONE)],
            "LINEAR_SWEPT_SPHERES",
        );
    }

    #[test]
    fn a_copy_needs_the_pipeline_flags_that_the_contents_of_its_source_need() {
        const NONE: RayTracingPipelineFlags = RayTracingPipelineFlags::empty();
        let log = Log::new();
        let bottom = StateProbe::default();
        let names = [bottom.retained(owned(&log, "bottom"))];
        let (top, copy) = (StateProbe::default(), kept(&log, "copy"));
        bottom
            .build_with(RayTracingPipelineFlags::SPHERES, &[])
            .apply();
        top.build_with(RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES, &names)
            .apply();
        let source = top.retained(owned(&log, "top")).state;
        let read_source = |destination: &SharedState| {
            let mut recording = Recording::default();
            let state = source.borrow();
            recording.record(
                structure(64),
                StateUpdate {
                    built: state
                        .built
                        .as_deref()
                        .cloned()
                        .expect("the source is built"),
                    bottom_levels: BottomLevels::Copied(state.bottom_levels.clone()),
                    source: Some(SourceRead::of(&source)),
                    ..update(destination, Vec::new(), None)
                },
            );
            recording
        };
        let both = "SPHERES | LINEAR_SWEPT_SPHERES";
        assert_lacks(&[read_source(&copy.state), trace(&copy, NONE)], both);
        read_source(&copy.state).apply();
        assert_lacks(&[trace(&copy, NONE)], both);
        check_reads(&[trace(&copy, RayTracingPipelineFlags::all())]).expect("it has the flags");
    }

    #[test]
    fn a_build_of_the_first_instances_reads_only_the_structures_that_these_name() {
        let log = Log::new();
        let named = |index, name| (index, RecordLayout::Optix.named(kept(&log, name)));
        let structures = [named(0, "first"), named(2, "second")];
        let count = |instances| named_by(&structures, instances).count();
        assert_eq!([0, 1, 2, 3].map(count), [0, 1, 1, 2]);
    }

    #[test]
    fn check_reads_refuses_an_optix_record_older_than_a_build_or_a_copy_of_its_structure() {
        let log = Log::new();
        let (bottom, top) = (kept(&log, "bottom"), kept(&log, "top"));
        let read_now = |layout| {
            let mut recording = Recording::default();
            recording.record(
                structure(48),
                StateUpdate {
                    bottom_levels: read_by(layout, vec![bottom.clone()]),
                    ..update(&top.state, Vec::new(), None)
                },
            );
            recording
        };
        let optix = || read_now(RecordLayout::Optix);
        let rebuild = || build_over(&bottom.state, Vec::new());
        let copy_into = || copy_of(&SharedState::default(), &bottom.state);
        let update_in_place = || read_of(&bottom.state, &bottom.state);
        let refused = |recordings: &[Recording]| {
            let error = check_reads(recordings).expect_err("the record holds an old handle");
            assert_invalid_with(
                &error,
                Operation::Submit,
                "an instance buffer holds the handle",
            );
        };
        rebuild().apply();

        check_reads(&[optix(), rebuild()]).expect("the rebuild follows the read");
        check_reads(&[update_in_place(), optix(), bind(&top)]).expect("an update refits");
        refused(&[rebuild(), optix()]);
        refused(&[copy_into(), optix()]);
        check_reads(&[rebuild(), read_now(RecordLayout::Standard), bind(&top)])
            .expect("the record holds an address, which stays");

        let old = optix();
        update_in_place().apply();
        check_reads(std::slice::from_ref(&old)).expect("an update refits");
        rebuild().apply();
        refused(&[old]);
        check_reads(&[optix(), bind(&top)]).expect("the record was written after the rebuild");
    }

    #[test]
    fn a_recorded_build_moves_its_clones_into_the_state_at_the_submission_and_releases_the_old() {
        let log = Log::new();
        let state = SharedState::default();
        let first = kept(&log, "first");
        let mut recording = Recording::default();
        recording.record(structure(16), update(&state, vec![first.clone()], None));
        drop(first);
        assert!(state.borrow().built.is_none());
        assert_eq!(
            log.events(),
            [Event::add_ref("first", 2), Event::release("first", 1)]
        );
        recording.apply();
        assert_eq!(state.borrow().generation, 1);
        assert_eq!(state.borrow().bottom_levels.len(), 1);
        let query = SharedTarget::default();
        let second = kept(&log, "second");
        let mut recording = Recording::default();
        recording.record(
            structure(16),
            update(&state, vec![second], Some(Rc::clone(&query))),
        );
        state.borrow_mut().compacted_size = Some(64);
        recording.apply();
        assert_eq!(
            log.events()[2..],
            [Event::release("first", 0), Event::freed("first")]
        );
        let current = state.borrow();
        assert_eq!(current.generation, 2);
        assert_eq!(current.compacted_size, None);
        assert_eq!(
            current.built.as_deref(),
            Some(&built(
                Shape::Instances(1),
                AccelerationStructureBuildFlags::ALLOW_COMPACTION,
            ))
        );
        drop(current);
        let target: Option<QueryTarget> = query.borrow().clone();
        let target = target.expect("the submission names the structure of the query");
        assert_eq!(target.generation, 2);
        assert!(Rc::ptr_eq(
            &target.state.upgrade().expect("the state lives"),
            &state
        ));
        drop(state);
        assert_eq!(
            log.events()[4..],
            [Event::release("second", 0), Event::freed("second")]
        );
    }

    #[test]
    fn a_recording_keeps_the_structures_that_it_retains_until_it_is_applied() {
        let log = Log::new();
        let state = SharedState::default();
        state.borrow_mut().bottom_levels.push(BottomLevel {
            structure: kept(&log, "bottom"),
            generation: 0,
        });
        let top = owned(&log, "top");
        let mut recording = Recording::default();
        recording.retain(
            Retained {
                structure: top.clone(),
                state: Rc::clone(&state),
            },
            None,
        );
        drop(top);
        drop(state);
        assert_eq!(
            log.events(),
            [Event::add_ref("top", 2), Event::release("top", 1)]
        );
        recording.apply();
        assert_eq!(
            log.events()[2..],
            [
                Event::release("top", 0),
                Event::freed("top"),
                Event::release("bottom", 0),
                Event::freed("bottom"),
            ]
        );
    }

    #[test]
    fn a_dropped_recording_applies_nothing_and_releases_its_clones() {
        let log = Log::new();
        let state = SharedState::default();
        let mut recording = Recording::default();
        recording.record(
            structure(16),
            update(&state, vec![kept(&log, "bottom")], None),
        );
        drop(recording);
        assert!(state.borrow().built.is_none());
        assert_eq!(
            log.events(),
            [Event::release("bottom", 0), Event::freed("bottom")]
        );
    }
}
