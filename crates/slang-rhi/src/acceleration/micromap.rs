use std::cell::RefCell;
use std::ffi::c_void;
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::ptr::{self, NonNull};
use std::rc::Rc;

use slang_rhi_sys::{
    AccelerationStructureMicromapLink, AccelerationStructureOpacityMicromapDesc, BufferOffsetPair,
    IBuffer, ICommandEncoder, IDevice, IMicromap, MicromapIndexFormat, MicromapIndexingMode,
    MicromapUsageCount,
};

use super::micromap_data::{MicromapData, OpacityMicromapLinkData};
use super::{INDEX_SIZE, buffer_at, check_input_buffer, check_span};
use crate::buffer::{Buffer, BufferUsage, MemoryType, Region, check_region};
use crate::command::CommandEncoder;
use crate::device::{Device, DeviceInfo, DeviceType};
use crate::error::{self, Error, Operation, Result, check_device};
use crate::geometry_feature::GeometryFeature;
use crate::guard;
use crate::owned::Owned;

/// The largest subdivision level of an entry of a micromap that a graphics
/// API defines.
pub(super) const MAX_SUBDIVISION_LEVEL: u32 = 12;

/// The size in bytes of the record of one entry of a micromap.
const TRIANGLE_SIZE: u32 = 8;

/// The format of the opacity values of one entry of a [`Micromap`].
///
/// The values of an entry are packed from the least significant bit of its
/// first byte.
///
/// The enumeration is non-exhaustive, so a later version can add formats, and
/// a `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`CommandEncoder::build_micromap`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum OpacityMicromapFormat {
    /// One bit for each micro-triangle: 0 for transparent and 1 for opaque.
    TwoState,
    /// Two bits for each micro-triangle: 0 for transparent, 1 for opaque, 2
    /// for unknown and rather transparent, and 3 for unknown and rather
    /// opaque.
    ///
    /// A ray that hits an unknown micro-triangle runs the any-hit entry point
    /// or gives a candidate to its ray query. An override to two states makes
    /// each unknown state the opaque or the transparent one that it is close
    /// to.
    FourState,
}

impl OpacityMicromapFormat {
    fn to_raw(self) -> slang_rhi_sys::OpacityMicromapFormat {
        match self {
            Self::TwoState => slang_rhi_sys::OpacityMicromapFormat::TwoState,
            Self::FourState => slang_rhi_sys::OpacityMicromapFormat::FourState,
        }
    }
}

/// How many entries of a [`Micromap`] have one subdivision level and format,
/// or how many triangles of a geometry use such entries.
///
/// # Examples
///
/// See the example of [`CommandEncoder::build_micromap`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_structs,
    reason = "a program builds the count with a struct literal, whose field names keep the numbers apart"
)]
pub struct MicromapUsage {
    /// The number of entries or triangles, which is above 0.
    pub count: u32,
    /// The subdivision level of the entries, which is at most 12. An entry
    /// of the level `n` divides its triangle into `4^n` micro-triangles.
    pub subdivision_level: u32,
    /// The format of the entries.
    pub format: OpacityMicromapFormat,
}

impl MicromapUsage {
    fn to_raw(self) -> MicromapUsageCount {
        MicromapUsageCount {
            count: self.count,
            subdivisionLevel: self.subdivision_level,
            format: self.format.to_raw().0,
        }
    }
}

/// The record of one entry of a [`Micromap`], which the build reads from the
/// buffer `triangles` of [`MicromapBuildDesc::new`].
///
/// # Examples
///
/// This example shows the bytes of a record:
///
/// ```
/// use slang_rhi::{MicromapTriangle, OpacityMicromapFormat};
///
/// let record = MicromapTriangle {
///     data_offset: 256,
///     subdivision_level: 3,
///     format: OpacityMicromapFormat::FourState,
/// };
/// assert_eq!(record.to_bytes(), [0, 1, 0, 0, 3, 0, 2, 0]);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_structs,
    reason = "a program builds the record with a struct literal, whose field names keep the numbers apart"
)]
pub struct MicromapTriangle {
    /// The offset in bytes of the opacity values of the entry in the data
    /// buffer.
    pub data_offset: u32,
    /// The subdivision level of the entry.
    pub subdivision_level: u16,
    /// The format of the entry.
    pub format: OpacityMicromapFormat,
}

impl MicromapTriangle {
    /// Returns the 8 bytes of the record as the device reads them.
    ///
    /// # Examples
    ///
    /// See the example of [`MicromapTriangle`].
    #[must_use]
    pub fn to_bytes(self) -> [u8; 8] {
        let format: u16 = match self.format {
            OpacityMicromapFormat::TwoState => 1,
            OpacityMicromapFormat::FourState => 2,
        };
        let [offset0, offset1, offset2, offset3] = self.data_offset.to_le_bytes();
        let [level0, level1] = self.subdivision_level.to_le_bytes();
        let [format0, format1] = format.to_le_bytes();
        [
            offset0, offset1, offset2, offset3, level0, level1, format0, format1,
        ]
    }
}

/// A value of an index buffer of an [`OpacityMicromapLink`] that gives a whole
/// triangle one state instead of an entry of the micromap.
///
/// The enumeration is non-exhaustive, so a later version can add values, and
/// a `match` on it needs a wildcard arm.
///
/// # Examples
///
/// This example gives the first triangle the entry 0 and makes the second one
/// transparent:
///
/// ```
/// use slang_rhi::OpacityMicromapSpecialIndex;
///
/// let indices = [0, OpacityMicromapSpecialIndex::FullyTransparent.to_bits()];
/// assert_eq!(indices, [0, 0xFFFF_FFFF]);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[expect(
    clippy::enum_variant_names,
    reason = "each name says that the state holds for the full triangle"
)]
pub enum OpacityMicromapSpecialIndex {
    /// The triangle is transparent, so no ray hits it.
    FullyTransparent,
    /// The triangle is opaque.
    FullyOpaque,
    /// The triangle is unknown and rather transparent.
    FullyUnknownTransparent,
    /// The triangle is unknown and rather opaque.
    FullyUnknownOpaque,
}

impl OpacityMicromapSpecialIndex {
    /// Returns the `u32` value of the index, whose bits are those of the
    /// `i32` values -1 to -4.
    ///
    /// # Examples
    ///
    /// See the example of [`OpacityMicromapSpecialIndex`].
    #[must_use]
    pub fn to_bits(self) -> u32 {
        let index: i32 = match self {
            Self::FullyTransparent => -1,
            Self::FullyOpaque => -2,
            Self::FullyUnknownTransparent => -3,
            Self::FullyUnknownOpaque => -4,
        };
        index.cast_unsigned()
    }
}

bitflags::bitflags! {
    /// What a build of a [`Micromap`] favours. The two flags exclude each
    /// other.
    ///
    /// # Examples
    ///
    /// See the example of [`CommandEncoder::build_micromap`].
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct MicromapBuildFlags: u32 {
        /// The build favours fast traces over a fast build.
        const PREFER_FAST_TRACE = 1 << 0;
        /// The build favours a fast build over fast traces.
        const PREFER_FAST_BUILD = 1 << 1;
    }
}

impl MicromapBuildFlags {
    fn to_raw(self) -> slang_rhi_sys::MicromapBuildFlags {
        slang_rhi_sys::MicromapBuildFlags(self.bits())
    }
}

/// The description of a build of a [`Micromap`], for
/// [`Device::micromap_sizes`] and [`CommandEncoder::build_micromap`].
///
/// # Examples
///
/// See the example of [`CommandEncoder::build_micromap`].
#[derive(Clone, Copy, Debug)]
pub struct MicromapBuildDesc<'a> {
    data: &'a Buffer,
    triangles: &'a Buffer,
    usage: &'a [MicromapUsage],
    source: Option<&'a Rc<[MicromapUsage]>>,
    flags: MicromapBuildFlags,
}

impl<'a> MicromapBuildDesc<'a> {
    /// Creates the description of a build without flags.
    ///
    /// `data` holds the opacity values of the entries, and `triangles` holds
    /// the bytes of one [`MicromapTriangle`] for each entry, from its start.
    /// Both have the use
    /// [`BufferUsage::MICROMAP_BUILD_INPUT`]. `usage` counts the entries of
    /// each subdivision level and format.
    ///
    /// The crate reads neither buffer. [`MicromapData`] gives the same
    /// description from host data without unsafe code.
    ///
    /// # Examples
    ///
    /// This example describes a micromap whose `count` entries are the values
    /// of one byte each:
    ///
    /// ```no_run
    /// use slang_rhi::{Buffer, MicromapBuildDesc, MicromapUsage};
    ///
    /// /// # Safety
    /// ///
    /// /// `triangles` holds `usage.count` records of the level and the format
    /// /// of `usage` whose opacity values lie inside `data`, in each size
    /// /// query that uses the result and from the recording of each build that
    /// /// uses it until the device has finished the build, and the device takes
    /// /// the level.
    /// unsafe fn describe<'a>(
    ///     data: &'a Buffer,
    ///     triangles: &'a Buffer,
    ///     usage: &'a [MicromapUsage; 1],
    /// ) -> MicromapBuildDesc<'a> {
    ///     // SAFETY: the caller guarantees the records, their values, and the
    ///     // level.
    ///     unsafe { MicromapBuildDesc::new(data, triangles, usage) }
    /// }
    /// # let _ = describe;
    /// ```
    ///
    /// # Safety
    ///
    /// These conditions hold in each size query that uses the result, for the
    /// whole call, and in each build that uses it, from the call that records
    /// the build until the device has finished it. Breaking any of them is
    /// undefined behaviour.
    ///
    /// - `usage` is the histogram of the records of `triangles`.
    /// - The opacity values of each record lie inside `data`, at an offset
    ///   with the alignment that the graphics API needs, which is 1 byte on
    ///   Vulkan.
    /// - The device takes the subdivision level of each record. slang-rhi does
    ///   not report the largest one. Every Vulkan device with opacity
    ///   micromaps takes levels up to 3, and OptiX takes levels up to 12.
    #[must_use]
    pub unsafe fn new(data: &'a Buffer, triangles: &'a Buffer, usage: &'a [MicromapUsage]) -> Self {
        Self {
            data,
            triangles,
            usage,
            source: None,
            flags: MicromapBuildFlags::empty(),
        }
    }

    /// Creates the description of a build of the entries `data` without
    /// flags.
    ///
    /// # Examples
    ///
    /// See the example of [`CommandEncoder::build_micromap`].
    #[must_use]
    pub fn from_data(data: &'a MicromapData) -> Self {
        let (bits, triangles, histogram) = data.build_inputs();
        Self {
            data: bits,
            triangles,
            usage: histogram,
            source: Some(histogram),
            flags: MicromapBuildFlags::empty(),
        }
    }

    /// Returns the histogram of the entries, which is that of the
    /// [`MicromapData`] itself when the description comes from one.
    fn histogram(&self) -> Rc<[MicromapUsage]> {
        self.source.map_or_else(|| self.usage.into(), Rc::clone)
    }

    /// Returns a copy with the flags `flags`.
    ///
    /// # Examples
    ///
    /// See the example of [`CommandEncoder::build_micromap`].
    #[must_use]
    pub fn with_flags(self, flags: MicromapBuildFlags) -> Self {
        Self { flags, ..self }
    }

    fn facts(&self) -> BuildInputFacts<'a> {
        BuildInputFacts {
            data: Region::of(self.data),
            triangles: Region::of(self.triangles),
            usage: self.usage,
            flags: self.flags,
        }
    }

    fn to_raw(self, operation: Operation) -> Result<RawBuild> {
        RawBuild::new(
            self.data.as_non_null(),
            self.triangles.as_non_null(),
            self.usage,
            self.flags,
            operation,
        )
    }
}

/// The sizes that a build of a [`Micromap`] needs, which
/// [`Device::micromap_sizes`] returns.
///
/// # Examples
///
/// See the example of [`CommandEncoder::build_micromap`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MicromapSizes {
    micromap: u64,
    scratch: u64,
}

impl MicromapSizes {
    /// Returns the size in bytes of the micromap.
    ///
    /// # Examples
    ///
    /// See the example of [`CommandEncoder::build_micromap`].
    #[must_use]
    pub fn micromap_size(&self) -> u64 {
        self.micromap
    }

    /// Returns the size in bytes of the scratch buffer of the build.
    ///
    /// # Examples
    ///
    /// See the example of [`CommandEncoder::build_micromap`].
    #[must_use]
    pub fn scratch_size(&self) -> u64 {
        self.scratch
    }
}

/// The state that the clones of one micromap share, which only advances.
#[derive(Debug, Default)]
enum MicromapState {
    /// No command encoder has recorded a build.
    #[default]
    Empty,
    /// A command encoder has recorded a build, and the queue has not received
    /// its command buffer.
    Recorded,
    /// A submitted command buffer has built the micromap, with this
    /// histogram, whose allocation also identifies the [`MicromapData`] that
    /// the micromap was built from.
    Built(Rc<[MicromapUsage]>),
}

type SharedMicromapState = Rc<RefCell<MicromapState>>;

/// A recorded build of a micromap, which the submission of its command buffer
/// applies.
#[derive(Debug)]
pub(super) struct MicromapBuild {
    state: SharedMicromapState,
    histogram: Rc<[MicromapUsage]>,
}

impl MicromapBuild {
    /// Marks the micromap of `state` as recorded and returns the build that a
    /// submission applies.
    fn record(state: &SharedMicromapState, histogram: Rc<[MicromapUsage]>) -> Self {
        *state.borrow_mut() = MicromapState::Recorded;
        Self {
            state: Rc::clone(state),
            histogram,
        }
    }

    /// Marks the micromap as built, after the queue has received the command
    /// buffer.
    pub(super) fn apply(self) {
        *self.state.borrow_mut() = MicromapState::Built(self.histogram);
    }
}

/// An opacity micromap of a device: for each of its entries, the opacity of
/// the micro-triangles into which the entry divides a triangle.
///
/// A geometry of triangles links a micromap with
/// [`AccelerationStructureBuildInputTriangles::with_opacity_micromap`](crate::AccelerationStructureBuildInputTriangles::with_opacity_micromap),
/// and a ray then passes through each transparent micro-triangle and hits
/// each opaque one without an any-hit entry point. The device needs
/// [`DeviceInfo::opacity_micromaps`](crate::DeviceInfo::opacity_micromaps).
///
/// Create one with [`Device::create_micromap`] and fill it with
/// [`CommandEncoder::build_micromap`]. A micromap is built at most once, so
/// the structures that link it stay valid. It counts as built once a command
/// buffer that builds it has been submitted, and a micromap whose command
/// buffer was dropped instead is never built, so create another in that case.
///
/// A structure keeps every micromap that its contents link alive, so a
/// program may drop its handles of a micromap after the submission of the
/// build of the structure.
///
/// [`Clone`] returns another handle to the same micromap, which adds a
/// reference to it in slang-rhi and shares its state.
///
/// A micromap is neither [`Send`] nor [`Sync`], because slang-rhi documents
/// no rule for the use of its objects from several threads.
///
/// # Examples
///
/// See the example of [`CommandEncoder::build_micromap`].
///
/// A micromap cannot move to another thread, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::Micromap>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::Micromap>();
/// ```
#[derive(Clone, Debug)]
pub struct Micromap {
    raw: Owned<IMicromap>,
    device: Device,
    size: u64,
    state: SharedMicromapState,
}

impl Micromap {
    /// Returns the size of the micromap in bytes.
    ///
    /// # Examples
    ///
    /// See the example of [`CommandEncoder::build_micromap`].
    #[must_use]
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Returns the histogram of the entries once the micromap is built.
    fn histogram(&self) -> Option<Rc<[MicromapUsage]>> {
        match &*self.state.borrow() {
            MicromapState::Built(histogram) => Some(Rc::clone(histogram)),
            MicromapState::Empty | MicromapState::Recorded => None,
        }
    }
}

/// The state of a micromap changes by whole assignments only, so a panic
/// leaves none half changed.
impl UnwindSafe for Micromap {}

/// The state of a micromap changes by whole assignments only, so a panic
/// leaves none half changed.
impl RefUnwindSafe for Micromap {}

/// The link from a geometry of triangles to the entries of a [`Micromap`],
/// for
/// [`AccelerationStructureBuildInputTriangles::with_opacity_micromap`](crate::AccelerationStructureBuildInputTriangles::with_opacity_micromap).
///
/// # Examples
///
/// See the example of [`CommandEncoder::build_micromap`].
///
/// This example links the entries from the entry 4 on through one index for
/// each triangle:
///
/// ```no_run
/// use slang_rhi::{Buffer, Micromap, MicromapUsage, OpacityMicromapLink};
///
/// /// # Safety
/// ///
/// /// `indices` holds one `u32` for each triangle of the geometry, which is a
/// /// special index or names, plus 4, an entry of `micromap`, and `usage` is
/// /// the histogram of the entries that they name. Both hold from the
/// /// recording of each build that uses the result until the device has
/// /// finished the build.
/// unsafe fn link<'a>(
///     micromap: &'a Micromap,
///     usage: &'a [MicromapUsage],
///     indices: &'a Buffer,
/// ) -> OpacityMicromapLink<'a> {
///     // SAFETY: the caller guarantees the indices and the usage.
///     unsafe { OpacityMicromapLink::new(micromap, usage, 4).with_indices(indices) }
/// }
/// # let _ = link;
/// ```
#[derive(Clone, Copy, Debug)]
pub struct OpacityMicromapLink<'a> {
    micromap: &'a Micromap,
    usage: &'a [MicromapUsage],
    indices: Option<&'a Buffer>,
    index_values: Option<&'a Rc<[u32]>>,
    base: u32,
    triangle_count: Option<u32>,
}

impl<'a> OpacityMicromapLink<'a> {
    /// Creates a link in which the triangle `i` uses the entry `base + i` of
    /// `micromap`, where `usage` counts the triangles of the geometry that use
    /// the entries of each subdivision level and format.
    ///
    /// On CUDA, a build and a size query refuse a link without indices whose
    /// `base` is above 0 with an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), because OptiX
    /// gives the triangle `i` the entry `i` there. A link that
    /// [`OpacityMicromapLink::with_indices`] returns takes every base.
    ///
    /// # Examples
    ///
    /// See the example of [`OpacityMicromapLink`].
    ///
    /// # Safety
    ///
    /// In each size query and build that uses the result, `usage` is the
    /// histogram of the entries that the triangles of the geometry name.
    /// Breaking this is undefined behaviour. The crate does not compare the
    /// two, and [`OpacityMicromapLink::from_data`] gives a link without unsafe
    /// code.
    #[must_use]
    pub unsafe fn new(micromap: &'a Micromap, usage: &'a [MicromapUsage], base: u32) -> Self {
        Self {
            micromap,
            usage,
            indices: None,
            index_values: None,
            base,
            triangle_count: None,
        }
    }

    /// Creates the link to `micromap` that `data` describes.
    ///
    /// # Examples
    ///
    /// See the example of [`CommandEncoder::build_micromap`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, unless a submitted command buffer has
    /// built `micromap` from the same [`MicromapData`] that `data` was created
    /// from.
    pub fn from_data(micromap: &'a Micromap, data: &'a OpacityMicromapLinkData) -> Result<Self> {
        check_source(micromap.histogram().as_ref(), data.source())?;
        let (indices, index_values) = data.indices().unzip();
        Ok(Self {
            micromap,
            usage: data.usage(),
            indices,
            index_values,
            base: data.base(),
            triangle_count: Some(data.triangle_count()),
        })
    }

    /// Returns a copy in which the triangle `i` uses the entry that the index
    /// `i` of `indices` names, counted from the base of the link, or has the
    /// state of an [`OpacityMicromapSpecialIndex`].
    ///
    /// The indices are `u32` values, one for each triangle, from the start of
    /// a buffer with the use
    /// [`BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT`]. The usage of the
    /// link counts each triangle whose index names an entry, and not those
    /// with a special index. A geometry whose triangles all have a special
    /// index cannot link a micromap, because its usage is empty.
    ///
    /// # Examples
    ///
    /// See the example of [`OpacityMicromapLink`].
    ///
    /// # Safety
    ///
    /// In each size query and build that uses the result, each index is an
    /// [`OpacityMicromapSpecialIndex`] or, plus the base of the link, names an
    /// entry of the micromap, and the usage of the link is the histogram of the
    /// entries that the indices name. This holds from the call that records
    /// the build until the device has finished it.
    ///
    /// In each update that uses the result, the indices have the same values
    /// as those of the build that made the contents of the source.
    ///
    /// Breaking any of this is undefined behaviour.
    #[must_use]
    pub unsafe fn with_indices(self, indices: &'a Buffer) -> Self {
        Self {
            indices: Some(indices),
            index_values: None,
            triangle_count: None,
            ..self
        }
    }

    /// Returns the index buffer of the link, which a build reads.
    pub(super) fn index_buffer(&self) -> Option<NonNull<IBuffer>> {
        self.indices.map(Buffer::as_non_null)
    }

    pub(super) fn facts(&self) -> LinkFacts {
        LinkFacts {
            micromap: LinkedMicromap(self.micromap.raw.clone()),
            device: self.micromap.device.as_non_null(),
            histogram: self.micromap.histogram(),
            usage: self.usage.to_vec(),
            base: self.base,
            indices: self
                .indices
                .map(|indices| (Region::of(indices), indices.as_non_null())),
            index_values: self.index_values.map(Rc::clone),
            triangle_count: self.triangle_count,
        }
    }
}

/// A reference to a micromap that a link names, which equals another one of
/// the same micromap.
///
/// Both sides of a comparison keep their micromap alive, so no two micromaps
/// share an address.
#[derive(Clone, Debug)]
struct LinkedMicromap(Owned<IMicromap>);

impl PartialEq for LinkedMicromap {
    fn eq(&self, other: &Self) -> bool {
        self.0.as_non_null() == other.0.as_non_null()
    }
}

impl Eq for LinkedMicromap {}

/// What the checks read of a link, with a histogram only when the micromap is
/// built.
#[derive(Clone, Debug)]
pub(super) struct LinkFacts {
    micromap: LinkedMicromap,
    device: NonNull<IDevice>,
    histogram: Option<Rc<[MicromapUsage]>>,
    usage: Vec<MicromapUsage>,
    base: u32,
    indices: Option<(Region, NonNull<IBuffer>)>,
    /// The values of the indices, which the crate knows only of
    /// [`OpacityMicromapLinkData`].
    index_values: Option<Rc<[u32]>>,
    /// The number of triangles that the data of the link was created for.
    triangle_count: Option<u32>,
}

/// The link of a geometry, which an update must keep and which keeps the
/// micromap alive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LinkShape {
    micromap: LinkedMicromap,
    usage: Vec<MicromapUsage>,
    base: u32,
    indexed: bool,
    index_values: Option<Rc<[u32]>>,
}

impl LinkShape {
    pub(super) fn drop_index_values(&mut self) {
        self.index_values = None;
    }
}

/// What the checks read of the inputs of a build of a micromap.
#[derive(Clone, Copy, Debug)]
struct BuildInputFacts<'a> {
    data: Region,
    triangles: Region,
    usage: &'a [MicromapUsage],
    flags: MicromapBuildFlags,
}

/// What the checks read of the destination and the scratch of a build of a
/// micromap.
#[derive(Clone, Copy, Debug)]
struct BuildTargetFacts {
    device: NonNull<IDevice>,
    size: u64,
    empty: bool,
    scratch: Region,
    scratch_is_input: bool,
}

/// Checks that a micromap with the histogram `built` was built from the
/// [`MicromapData`] with the histogram `source`.
fn check_source(built: Option<&Rc<[MicromapUsage]>>, source: &Rc<[MicromapUsage]>) -> Result<()> {
    match built {
        Some(built) if Rc::ptr_eq(built, source) => Ok(()),
        Some(_) => Err(Error::invalid(
            Operation::LinkOpacityMicromap,
            "the micromap was not built from the data that the link was created from",
        )),
        None => Err(Error::invalid(
            Operation::LinkOpacityMicromap,
            "the micromap is not built by a submitted command buffer",
        )),
    }
}

/// Checks the counts `usage`, which an error calls `what`, and returns their
/// sum.
fn check_usage(usage: &[MicromapUsage], what: &str, operation: Operation) -> Result<u32> {
    if usage.is_empty() {
        return Err(Error::invalid(operation, format!("{what} is empty")));
    }
    let mut sum: u32 = 0;
    for (position, entry) in usage.iter().enumerate() {
        let MicromapUsage {
            count,
            subdivision_level,
            format,
        } = *entry;
        if count == 0 {
            return Err(Error::invalid(
                operation,
                format!("{what} has the count 0 at the position {position}"),
            ));
        }
        if subdivision_level > MAX_SUBDIVISION_LEVEL {
            return Err(Error::invalid(
                operation,
                format!(
                    "{what} has the subdivision level {subdivision_level}, which is above {MAX_SUBDIVISION_LEVEL}"
                ),
            ));
        }
        if usage
            .iter()
            .take(position)
            .any(|earlier| same_kind(earlier, entry))
        {
            return Err(Error::invalid(
                operation,
                format!("{what} has the level {subdivision_level} of {format:?} twice"),
            ));
        }
        sum = sum.checked_add(count).ok_or_else(|| {
            Error::invalid(
                operation,
                format!("the sum of the counts of {what} overflows"),
            )
        })?;
    }
    Ok(sum)
}

/// Returns whether two counts are of entries of one level and format.
pub(super) fn same_kind(left: &MicromapUsage, right: &MicromapUsage) -> bool {
    (left.subdivision_level, left.format) == (right.subdivision_level, right.format)
}

/// Checks the inputs of a build of a micromap on `device`.
fn check_build_inputs(
    facts: &BuildInputFacts<'_>,
    device: NonNull<IDevice>,
    operation: Operation,
) -> Result<()> {
    let unknown = facts.flags.bits() & !MicromapBuildFlags::all().bits();
    if unknown != 0 {
        return Err(Error::invalid(
            operation,
            format!("the micromap build flags hold the unknown bits {unknown:#x}"),
        ));
    }
    if facts.flags == MicromapBuildFlags::all() {
        return Err(Error::invalid(
            operation,
            "the micromap build flags hold both PREFER_FAST_TRACE and PREFER_FAST_BUILD, which Vulkan forbids together",
        ));
    }
    for (region, what) in [
        (&facts.data, "the data buffer"),
        (&facts.triangles, "the buffer of the triangle records"),
    ] {
        check_region(
            region,
            device,
            BufferUsage::MICROMAP_BUILD_INPUT,
            what,
            operation,
        )?;
    }
    let entries = check_usage(facts.usage, "the usage of the micromap", operation)?;
    check_span(
        0,
        entries,
        TRIANGLE_SIZE,
        TRIANGLE_SIZE,
        facts.triangles.size,
        "the triangle records",
        operation,
    )
}

/// Returns the alignment of the device address of the opacity values and that
/// of the triangle records that a device of the type `device_type` needs.
fn address_alignments(device_type: DeviceType) -> (u64, u64) {
    match device_type {
        DeviceType::Cuda => (128, 8),
        DeviceType::Default | DeviceType::D3d12 | DeviceType::Vulkan | DeviceType::Cpu => {
            (256, 256)
        }
    }
}

/// Checks the device addresses `data` of the opacity values and `triangles` of
/// the triangle records of a build on a device of the type `device_type`.
fn check_build_addresses(device_type: DeviceType, data: u64, triangles: u64) -> Result<()> {
    let (data_alignment, triangle_alignment) = address_alignments(device_type);
    for (what, address, alignment) in [
        ("the data buffer", data, data_alignment),
        (
            "the buffer of the triangle records",
            triangles,
            triangle_alignment,
        ),
    ] {
        if !address.is_multiple_of(alignment) {
            return Err(Error::invalid(
                Operation::BuildMicromap,
                format!(
                    "{what} has the device address {address:#x}, and a build on {device_type:?} needs a multiple of {alignment}"
                ),
            ));
        }
    }
    Ok(())
}

/// Checks the destination and the scratch of a build of a micromap on
/// `device`, before the sizes of the build are known.
fn check_build_target(facts: &BuildTargetFacts, device: NonNull<IDevice>) -> Result<()> {
    let operation = Operation::BuildMicromap;
    check_device(facts.device, device, "the micromap", operation)?;
    check_region(
        &facts.scratch,
        device,
        BufferUsage::UNORDERED_ACCESS,
        "the scratch buffer",
        operation,
    )?;
    if facts.scratch.memory != MemoryType::DeviceLocal {
        return Err(Error::invalid(
            operation,
            "the scratch buffer does not have DeviceLocal memory",
        ));
    }
    if facts.scratch_is_input {
        return Err(Error::invalid(
            operation,
            "the scratch buffer is also the data buffer or the buffer of the triangle records",
        ));
    }
    if !facts.empty {
        return Err(Error::invalid(
            operation,
            "a build of the micromap was already recorded, and a micromap is built at most once, so create another",
        ));
    }
    Ok(())
}

/// Checks that the destination and the scratch of `facts` hold what `sizes`
/// asks for.
fn check_build_sizes(facts: &BuildTargetFacts, sizes: &MicromapSizes) -> Result<()> {
    for (what, size, needed) in [
        ("the micromap", facts.size, sizes.micromap),
        ("the scratch buffer", facts.scratch.size, sizes.scratch),
    ] {
        if size < needed {
            return Err(Error::invalid(
                Operation::BuildMicromap,
                format!("{what} has {size} bytes, and the build needs {needed}"),
            ));
        }
    }
    Ok(())
}

/// Checks that a device of the type `device_type` takes a link without indices
/// that starts at the entry `base`, because OptiX defines such a link as one of
/// the triangle `i` to the entry `i`.
pub(super) fn check_linear_base(
    base: u32,
    device_type: DeviceType,
    operation: Operation,
) -> Result<()> {
    if device_type == DeviceType::Cuda && base > 0 {
        return Err(Error::unsupported(
            operation,
            format!(
                "a link without indices starts at the entry {base}, and OptiX takes such a link only from the entry 0, so use an indexed one"
            ),
        ));
    }
    Ok(())
}

/// Checks that a device of the type `device_type` takes the base of a link.
pub(super) fn check_link_form(
    facts: &LinkFacts,
    device_type: DeviceType,
    operation: Operation,
) -> Result<()> {
    if facts.indices.is_some() {
        return Ok(());
    }
    check_linear_base(facts.base, device_type, operation)
}

/// Checks the link of a geometry of `triangle_count` triangles of a build on
/// `device` and returns its shape.
pub(super) fn check_link(
    facts: &LinkFacts,
    triangle_count: u32,
    device: NonNull<IDevice>,
    operation: Operation,
) -> Result<LinkShape> {
    check_device(facts.device, device, "the micromap", operation)?;
    let Some(histogram) = &facts.histogram else {
        return Err(Error::invalid(
            operation,
            "the micromap is not built by a submitted command buffer",
        ));
    };
    if let Some(count) = facts
        .triangle_count
        .filter(|count| *count != triangle_count)
    {
        return Err(Error::invalid(
            operation,
            format!(
                "the data of the micromap link is for {count} triangles, and the geometry has {triangle_count}"
            ),
        ));
    }
    let used = check_usage(&facts.usage, "the usage of the micromap link", operation)?;
    if let Some(missing) = facts
        .usage
        .iter()
        .find(|usage| !histogram.iter().any(|entry| same_kind(entry, usage)))
    {
        return Err(Error::invalid(
            operation,
            format!(
                "the usage of the micromap link has the level {} of {:?}, which no entry of the micromap has",
                missing.subdivision_level, missing.format
            ),
        ));
    }
    if let Some((indices, _)) = &facts.indices {
        if used > triangle_count {
            return Err(Error::invalid(
                operation,
                format!(
                    "the usage of the micromap link counts {used} triangles of a geometry of {triangle_count}"
                ),
            ));
        }
        check_input_buffer(
            indices,
            device,
            "the index buffer of the micromap link",
            operation,
        )?;
        check_span(
            0,
            triangle_count,
            INDEX_SIZE,
            INDEX_SIZE,
            indices.size,
            "the indices of the micromap link",
            operation,
        )?;
    } else {
        if used != triangle_count {
            return Err(Error::invalid(
                operation,
                format!(
                    "the usage of a micromap link without indices counts {used} triangles of a geometry of {triangle_count}"
                ),
            ));
        }
        let entries: u64 = histogram.iter().map(|entry| u64::from(entry.count)).sum();
        let end = u64::from(facts.base) + u64::from(triangle_count);
        if end > entries {
            return Err(Error::invalid(
                operation,
                format!(
                    "the micromap link uses the entries up to {end} of a micromap of {entries}"
                ),
            ));
        }
    }
    Ok(LinkShape {
        micromap: facts.micromap.clone(),
        usage: facts.usage.clone(),
        base: facts.base,
        indexed: facts.indices.is_some(),
        index_values: facts.index_values.clone(),
    })
}

/// The raw description of a build of a micromap with the storage of its
/// histogram.
#[derive(Debug)]
struct RawBuild {
    histogram: Vec<MicromapUsageCount>,
    data: BufferOffsetPair,
    triangles: BufferOffsetPair,
    flags: MicromapBuildFlags,
    count: u32,
}

impl RawBuild {
    fn new(
        data: NonNull<IBuffer>,
        triangles: NonNull<IBuffer>,
        usage: &[MicromapUsage],
        flags: MicromapBuildFlags,
        operation: Operation,
    ) -> Result<Self> {
        Ok(Self {
            histogram: usage.iter().copied().map(MicromapUsage::to_raw).collect(),
            data: buffer_at(data, 0, operation)?,
            triangles: buffer_at(triangles, 0, operation)?,
            flags,
            count: count_of(usage, operation)?,
        })
    }

    /// Returns the descriptor of the build, which points into `self`.
    fn desc(&self) -> slang_rhi_sys::MicromapBuildDesc {
        slang_rhi_sys::MicromapBuildDesc {
            r#type: slang_rhi_sys::MicromapType::Opacity,
            flags: self.flags.to_raw(),
            dataBuffer: self.data,
            descriptorBuffer: self.triangles,
            descriptorStride: TRIANGLE_SIZE,
            histogram: self.histogram.as_ptr(),
            histogramCount: self.count,
        }
    }
}

/// Returns the number of elements of `usage`, whose distinct levels and
/// formats bound it far below the largest `u32`.
fn count_of(usage: &[MicromapUsage], operation: Operation) -> Result<u32> {
    u32::try_from(usage.len())
        .map_err(|_overflow| Error::invalid(operation, "a usage has too many elements"))
}

/// The raw links of the geometries of a build, with the storage that they
/// point to.
///
/// The elements of a [`Vec`] stay in place when the vector itself moves, so a
/// pointer to one stays valid while the value lives and changes nothing.
#[derive(Debug)]
pub(super) struct RawLinks {
    links: Vec<Option<AccelerationStructureOpacityMicromapDesc>>,
    #[expect(
        dead_code,
        reason = "the links point to the counts, and nothing else reads them"
    )]
    counts: Vec<Vec<MicromapUsageCount>>,
}

impl RawLinks {
    /// Converts the checked links of the geometries of a build, in their
    /// order.
    pub(super) fn new<'f>(
        links: impl IntoIterator<Item = Option<&'f LinkFacts>>,
        operation: Operation,
    ) -> Result<Self> {
        let mut counts = Vec::new();
        let links = links
            .into_iter()
            .map(|link| {
                let Some(link) = link else {
                    return Ok(None);
                };
                let usage: Vec<MicromapUsageCount> = link
                    .usage
                    .iter()
                    .copied()
                    .map(MicromapUsage::to_raw)
                    .collect();
                let raw = raw_link(link, &usage, operation)?;
                counts.push(usage);
                Ok(Some(raw))
            })
            .collect::<Result<_>>()?;
        Ok(Self { links, counts })
    }

    /// Returns the chain pointer of the input of the geometry `geometry`,
    /// which is null without a link and valid while `self` lives.
    pub(super) fn next(&self, geometry: usize) -> *const c_void {
        self.links
            .get(geometry)
            .and_then(Option::as_ref)
            .map_or(ptr::null(), |link| ptr::from_ref(link).cast::<c_void>())
    }
}

/// Converts a checked link to the raw link of slang-rhi, which points to
/// `counts`.
fn raw_link(
    facts: &LinkFacts,
    counts: &[MicromapUsageCount],
    operation: Operation,
) -> Result<AccelerationStructureOpacityMicromapDesc> {
    let mut link = AccelerationStructureMicromapLink {
        micromap: facts.micromap.0.as_ptr(),
        baseMicromapIndex: facts.base,
        usageCounts: counts.as_ptr(),
        usageCount: count_of(&facts.usage, operation)?,
        ..AccelerationStructureMicromapLink::default()
    };
    if let Some((_, indices)) = facts.indices {
        link.indexingMode = MicromapIndexingMode::Indexed;
        link.indexBuffer = buffer_at(indices, 0, operation)?;
        link.indexFormat = MicromapIndexFormat::Uint32;
        link.indexStride = INDEX_SIZE;
    }
    Ok(AccelerationStructureOpacityMicromapDesc {
        link,
        ..AccelerationStructureOpacityMicromapDesc::default()
    })
}

impl Device {
    /// Returns the sizes that the build `desc` of a micromap needs: the size
    /// of the micromap and that of the scratch buffer.
    ///
    /// # Examples
    ///
    /// See the example of [`CommandEncoder::build_micromap`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, when the device offers no opacity micromaps.
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when `desc` breaks a rule of
    /// [`CommandEncoder::build_micromap`] that concerns the inputs alone.
    /// Returns the error that slang-rhi reports for the query.
    pub fn micromap_sizes(&self, desc: &MicromapBuildDesc<'_>) -> Result<MicromapSizes> {
        let operation = Operation::GetMicromapSizes;
        GeometryFeature::OPACITY_MICROMAPS.check(self.info(), operation)?;
        check_build_inputs(&desc.facts(), self.as_non_null(), operation)?;
        self.raw_micromap_sizes(&desc.to_raw(operation)?, operation)
    }

    /// Asks slang-rhi for the sizes of a build of checked inputs.
    fn raw_micromap_sizes(&self, build: &RawBuild, operation: Operation) -> Result<MicromapSizes> {
        let desc = build.desc();
        let device = self.as_ptr();
        let mut sizes = slang_rhi_sys::MicromapSizes::default();
        let result = guard::call("IDevice::getMicromapSizes", || {
            // SAFETY: `device` is live while `self` lives, `desc` names
            // checked inputs, whose buffers the caller borrows through the
            // call, and the histogram of `build`, and `sizes` is a live
            // out-pointer.
            unsafe { IDevice::getMicromapSizes(device, &raw const desc, &raw mut sizes) }
        });
        error::check(operation, result, None)?;
        Ok(MicromapSizes {
            micromap: sizes.micromapSize,
            scratch: sizes.scratchSize,
        })
    }

    /// Creates a micromap of `size` bytes, which holds nothing until
    /// [`CommandEncoder::build_micromap`] fills it.
    ///
    /// Take the size from [`Device::micromap_sizes`].
    ///
    /// # Examples
    ///
    /// See the example of [`CommandEncoder::build_micromap`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, when the device offers no opacity micromaps.
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the size is 0. Returns the error
    /// that slang-rhi reports for the creation.
    pub fn create_micromap(&self, size: u64) -> Result<Micromap> {
        let operation = Operation::CreateMicromap;
        GeometryFeature::OPACITY_MICROMAPS.check(self.info(), operation)?;
        if size == 0 {
            return Err(Error::invalid(operation, "the size of the micromap is 0"));
        }
        let desc = slang_rhi_sys::MicromapDesc {
            r#type: slang_rhi_sys::MicromapType::Opacity,
            size,
            ..slang_rhi_sys::MicromapDesc::default()
        };
        let device = self.as_ptr();
        let mut out: *mut IMicromap = ptr::null_mut();
        let result = guard::call("IDevice::createMicromap", || {
            // SAFETY: `device` is live while `self` lives, `desc` is a live
            // descriptor of a size above 0, and `out` is a live out-pointer.
            unsafe { IDevice::createMicromap(device, &raw const desc, &raw mut out) }
        });
        error::check(operation, result, None)?;
        // SAFETY: the call succeeded, and slang-rhi returns the micromap with
        // one reference added for the caller.
        let raw = unsafe { Owned::adopt(out) }.ok_or_else(|| Error::null(operation))?;
        Ok(Micromap {
            raw,
            device: self.clone(),
            size,
            state: SharedMicromapState::default(),
        })
    }
}

impl CommandEncoder {
    /// Records the build `desc` of `micromap`, for which the device uses
    /// `scratch` as temporary memory.
    ///
    /// The recording is the one build of the micromap. The micromap counts as
    /// built once [`CommandQueue::submit`](crate::CommandQueue::submit) has
    /// received the command buffer, so submit it before the program describes
    /// a geometry that links the micromap.
    ///
    /// # Examples
    ///
    /// This example builds a micromap whose one entry is an opaque triangle,
    /// and returns the size of a structure of the triangle `vertices` that
    /// links it. It needs a device with opacity micromaps, so it is compiled
    /// but not run:
    ///
    /// ```no_run
    /// use slang_rhi::{
    ///     AccelerationStructureBuildFlags, AccelerationStructureBuildInputTriangles,
    ///     AccelerationStructureBuildInputs, Buffer, BufferDesc, BufferUsage, Device,
    ///     MicromapBuildDesc, MicromapBuildFlags, MicromapData, MicromapEntry,
    ///     OpacityMicromapFormat, OpacityMicromapLink, OpacityMicromapLinkData,
    /// };
    ///
    /// fn linked_size(device: &Device, vertices: &Buffer) -> slang_rhi::Result<u64> {
    ///     let queue = device.queue()?;
    ///     let opaque = MicromapEntry {
    ///         subdivision_level: 0,
    ///         format: OpacityMicromapFormat::TwoState,
    ///         data: &[1],
    ///     };
    ///     let data = MicromapData::new(device, &[opaque])?;
    ///     let desc = MicromapBuildDesc::from_data(&data)
    ///         .with_flags(MicromapBuildFlags::PREFER_FAST_TRACE);
    ///     let sizes = device.micromap_sizes(&desc)?;
    ///     let micromap = device.create_micromap(sizes.micromap_size())?;
    ///     assert_eq!(micromap.size(), sizes.micromap_size());
    ///     let scratch = device.create_buffer(
    ///         &BufferDesc::new(sizes.scratch_size(), BufferUsage::UNORDERED_ACCESS),
    ///         None,
    ///     )?;
    ///     let mut encoder = queue.create_command_encoder()?;
    ///     encoder.build_micromap(&desc, &micromap, &scratch)?;
    ///     queue.submit([encoder.finish()?])?;
    ///
    ///     let link = OpacityMicromapLinkData::linear(&data, 0, 1)?;
    ///     let geometry = [AccelerationStructureBuildInputTriangles::new(vertices, 3)
    ///         .with_opacity_micromap(OpacityMicromapLink::from_data(&micromap, &link)?)];
    ///     let sizes = device.acceleration_structure_sizes(
    ///         &AccelerationStructureBuildInputs::Triangles(&geometry),
    ///         AccelerationStructureBuildFlags::empty(),
    ///     )?;
    ///     Ok(sizes.acceleration_structure_size())
    /// }
    /// # let _ = linked_size;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, when the device offers no opacity micromaps.
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before the build reaches slang-rhi, when one of these does not hold:
    ///
    /// - Every buffer and the micromap belong to the device of the encoder.
    /// - The flags hold no unknown bit and not both preferences.
    /// - The two inputs have the use [`BufferUsage::MICROMAP_BUILD_INPUT`].
    /// - The usage is not empty, holds each pair of a subdivision level and a
    ///   format once, and has only counts above 0 and levels up to 12. The
    ///   sum of its counts fits a `u32`.
    /// - The buffer of the triangle records holds 8 bytes for each entry that
    ///   the usage counts.
    /// - The device addresses of the two inputs are multiples of 256 on
    ///   Vulkan. On CUDA, that of the data is a multiple of 128, and that of
    ///   the triangle records a multiple of 8.
    /// - The scratch buffer has the use [`BufferUsage::UNORDERED_ACCESS`] and
    ///   [`MemoryType::DeviceLocal`] memory, and is neither input.
    /// - The micromap and the scratch buffer have at least the sizes that
    ///   [`Device::micromap_sizes`] returns for `desc`.
    /// - No earlier call recorded a build of the micromap, even when the
    ///   program dropped its command buffer.
    ///
    /// Returns the error that slang-rhi reports for the sizes.
    pub fn build_micromap(
        &mut self,
        desc: &MicromapBuildDesc<'_>,
        micromap: &Micromap,
        scratch: &Buffer,
    ) -> Result<()> {
        let device = self.device();
        self.record_micromap_build(desc, micromap, scratch, device.info(), |build| {
            device.raw_micromap_sizes(build, Operation::BuildMicromap)
        })
    }

    /// Checks and records the build `desc` of `micromap`, for a device that
    /// offers what `info` holds and whose sizes for a raw build `sizes`
    /// returns.
    fn record_micromap_build(
        &self,
        desc: &MicromapBuildDesc<'_>,
        micromap: &Micromap,
        scratch: &Buffer,
        info: &DeviceInfo,
        sizes: impl FnOnce(&RawBuild) -> Result<MicromapSizes>,
    ) -> Result<()> {
        let operation = Operation::BuildMicromap;
        let device = self.device();
        GeometryFeature::OPACITY_MICROMAPS.check(info, operation)?;
        check_build_inputs(&desc.facts(), device.as_non_null(), operation)?;
        let inputs = [desc.data.as_non_null(), desc.triangles.as_non_null()];
        let target = BuildTargetFacts {
            device: micromap.device.as_non_null(),
            size: micromap.size,
            empty: matches!(*micromap.state.borrow(), MicromapState::Empty),
            scratch: Region::of(scratch),
            scratch_is_input: inputs.contains(&scratch.as_non_null()),
        };
        check_build_target(&target, device.as_non_null())?;
        check_build_addresses(
            info.device_type(),
            desc.data.device_address(operation)?,
            desc.triangles.device_address(operation)?,
        )?;
        let build = desc.to_raw(operation)?;
        check_build_sizes(&target, &sizes(&build)?)?;
        let raw_desc = build.desc();
        let raw_scratch = buffer_at(scratch.as_non_null(), 0, operation)?;
        let destination = micromap.raw.as_ptr();
        self.recording()
            .borrow_mut()
            .handles_mut()
            .overwrite(scratch.handles());
        let encoder = self.as_ptr();
        guard::call("ICommandEncoder::buildMicromap", || {
            // SAFETY: `encoder` is live while `self` lives and records no
            // pass, because every pass ends before its method returns.
            // `raw_desc` names checked inputs, whose buffers `desc` borrows
            // through the call, and the histogram of `build`. The destination
            // is a live micromap of the device that no command writes, and
            // `raw_scratch` names the live scratch buffer. Both have the
            // checked sizes. slang-rhi keeps its own references to the objects
            // that the command names until the command buffer completes.
            unsafe {
                ICommandEncoder::buildMicromap(
                    encoder,
                    &raw const raw_desc,
                    destination,
                    &raw const raw_scratch,
                );
            }
        });
        let recorded = MicromapBuild::record(&micromap.state, desc.histogram());
        self.recording().borrow_mut().record_micromap(recorded);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        AccelerationStructureBuildFlags, AccelerationStructureGeometryFlags,
        AccelerationStructureInstanceFlags, BottomLevels, Built, InputFacts, Recording, Retained,
        Shape, SharedState, SourceRead, StateProbe, StateUpdate, TriangleFacts, TriangleShape,
        check_instance_flags, check_reads, check_supported, tests::check_bottom_level_build,
    };
    use super::*;
    use crate::error::ErrorKind;
    use crate::fake::{Event, FakeAccelerationStructure, FakeMicromap, Log};
    use crate::ray_tracing::RayTracingPipelineFlags;

    const LINK: Operation = Operation::BuildAccelerationStructure;

    fn device(address: usize) -> NonNull<IDevice> {
        NonNull::new(ptr::without_provenance_mut(address)).expect("non-zero")
    }

    fn buffer(address: usize) -> NonNull<IBuffer> {
        NonNull::new(ptr::without_provenance_mut(address)).expect("non-zero")
    }

    fn region(size: u64, usage: BufferUsage) -> Region {
        Region {
            device: device(8),
            size,
            usage,
            memory: MemoryType::DeviceLocal,
        }
    }

    fn two_state(count: u32, subdivision_level: u32) -> MicromapUsage {
        MicromapUsage {
            count,
            subdivision_level,
            format: OpacityMicromapFormat::TwoState,
        }
    }

    fn four_state(count: u32, subdivision_level: u32) -> MicromapUsage {
        MicromapUsage {
            format: OpacityMicromapFormat::FourState,
            ..two_state(count, subdivision_level)
        }
    }

    fn assert_invalid(result: Result<impl std::fmt::Debug>, operation: Operation, fragment: &str) {
        let error = result.expect_err(fragment);
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.operation(), operation);
        assert!(error.to_string().contains(fragment), "{error}");
    }

    #[test]
    fn the_values_of_a_micromap_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync + 'static>() {}
        assert_send_sync::<OpacityMicromapFormat>();
        assert_send_sync::<MicromapUsage>();
        assert_send_sync::<MicromapTriangle>();
        assert_send_sync::<OpacityMicromapSpecialIndex>();
        assert_send_sync::<MicromapBuildFlags>();
        assert_send_sync::<MicromapSizes>();
    }

    #[test]
    fn a_geometry_of_triangles_and_its_link_are_unwind_safe() {
        fn assert_unwind_safe<T: UnwindSafe + RefUnwindSafe>() {}
        assert_unwind_safe::<crate::AccelerationStructureBuildInputTriangles<'static>>();
        assert_unwind_safe::<OpacityMicromapLink<'static>>();
        assert_unwind_safe::<MicromapBuildDesc<'static>>();
        assert_unwind_safe::<MicromapData>();
    }

    #[test]
    fn each_format_flag_and_special_index_has_the_value_of_the_header() {
        for (format, raw) in [
            (
                OpacityMicromapFormat::TwoState,
                slang_rhi_sys::OpacityMicromapFormat::TwoState,
            ),
            (
                OpacityMicromapFormat::FourState,
                slang_rhi_sys::OpacityMicromapFormat::FourState,
            ),
        ] {
            let record = MicromapTriangle {
                data_offset: 0x0403_0201,
                subdivision_level: 0x0605,
                format,
            };
            let [format0, format1, format2, format3] = raw.0.to_le_bytes();
            assert_eq!(
                record.to_bytes(),
                [1, 2, 3, 4, 5, 6, format0, format1],
                "{format:?}"
            );
            assert_eq!([format2, format3], [0, 0]);
        }
        assert_eq!(
            size_of::<slang_rhi_sys::MicromapTriangleDesc>(),
            usize::try_from(TRIANGLE_SIZE).expect("fits")
        );
        for (flag, raw) in [
            (
                MicromapBuildFlags::PREFER_FAST_TRACE,
                slang_rhi_sys::MicromapBuildFlags::PreferFastTrace,
            ),
            (
                MicromapBuildFlags::PREFER_FAST_BUILD,
                slang_rhi_sys::MicromapBuildFlags::PreferFastBuild,
            ),
        ] {
            assert_eq!(flag.to_raw(), raw);
        }
        for (index, raw) in [
            (
                OpacityMicromapSpecialIndex::FullyTransparent,
                slang_rhi_sys::OpacityMicromapSpecialIndex::FullyTransparent,
            ),
            (
                OpacityMicromapSpecialIndex::FullyOpaque,
                slang_rhi_sys::OpacityMicromapSpecialIndex::FullyOpaque,
            ),
            (
                OpacityMicromapSpecialIndex::FullyUnknownTransparent,
                slang_rhi_sys::OpacityMicromapSpecialIndex::FullyUnknownTransparent,
            ),
            (
                OpacityMicromapSpecialIndex::FullyUnknownOpaque,
                slang_rhi_sys::OpacityMicromapSpecialIndex::FullyUnknownOpaque,
            ),
        ] {
            assert_eq!(index.to_bits(), raw.0.cast_unsigned());
        }
    }

    /// The facts of a build of two entries.
    fn inputs(usage: &[MicromapUsage]) -> BuildInputFacts<'_> {
        BuildInputFacts {
            data: region(1, BufferUsage::MICROMAP_BUILD_INPUT),
            triangles: region(16, BufferUsage::MICROMAP_BUILD_INPUT),
            usage,
            flags: MicromapBuildFlags::PREFER_FAST_BUILD,
        }
    }

    #[test]
    fn check_build_inputs_refuses_each_invalid_field() {
        let usage = [two_state(1, 0), four_state(1, 12)];
        let valid = inputs(&usage);
        let check = |facts: &BuildInputFacts<'_>| {
            check_build_inputs(facts, device(8), Operation::BuildMicromap)
        };
        check(&valid).expect("valid");
        let foreign = |region: Region| Region {
            device: device(16),
            ..region
        };
        let unused = |region: Region| Region {
            usage: BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT,
            ..region
        };
        for (facts, fragment) in [
            (
                BuildInputFacts {
                    flags: MicromapBuildFlags::from_bits_retain(4),
                    ..valid
                },
                "the unknown bits 0x4",
            ),
            (
                BuildInputFacts {
                    flags: MicromapBuildFlags::all(),
                    ..valid
                },
                "both PREFER_FAST_TRACE and PREFER_FAST_BUILD",
            ),
            (
                BuildInputFacts {
                    data: foreign(valid.data),
                    ..valid
                },
                "the data buffer belongs to another device",
            ),
            (
                BuildInputFacts {
                    triangles: foreign(valid.triangles),
                    ..valid
                },
                "the buffer of the triangle records belongs to another device",
            ),
            (
                BuildInputFacts {
                    data: unused(valid.data),
                    ..valid
                },
                "the data buffer does not have the use MICROMAP_BUILD_INPUT",
            ),
            (
                BuildInputFacts {
                    triangles: unused(valid.triangles),
                    ..valid
                },
                "the buffer of the triangle records does not have the use MICROMAP_BUILD_INPUT",
            ),
            (
                BuildInputFacts {
                    triangles: region(15, BufferUsage::MICROMAP_BUILD_INPUT),
                    ..valid
                },
                "2 elements of the triangle records",
            ),
        ] {
            assert_invalid(check(&facts), Operation::BuildMicromap, fragment);
        }
    }

    #[test]
    fn check_usage_refuses_each_invalid_count_and_returns_the_sum() {
        let check = |usage: &[MicromapUsage]| check_usage(usage, "the usage", LINK);
        assert_eq!(
            check(&[two_state(1, 1), four_state(2, 1), two_state(4, 12)]).expect("valid"),
            7
        );
        for (usage, fragment) in [
            (&[][..], "the usage is empty"),
            (
                &[two_state(1, 0), two_state(0, 1)],
                "the count 0 at the position 1",
            ),
            (&[two_state(1, 13)], "the subdivision level 13"),
            (
                &[two_state(1, 2), four_state(1, 2), two_state(3, 2)],
                "the level 2 of TwoState twice",
            ),
            (&[two_state(u32::MAX, 0), two_state(1, 1)], "overflows"),
        ] {
            assert_invalid(check(usage), LINK, fragment);
        }
    }

    #[test]
    fn check_build_target_refuses_each_invalid_field() {
        let valid = BuildTargetFacts {
            device: device(8),
            size: 64,
            empty: true,
            scratch: region(32, BufferUsage::UNORDERED_ACCESS),
            scratch_is_input: false,
        };
        check_build_target(&valid, device(8)).expect("valid");
        for (facts, fragment) in [
            (
                BuildTargetFacts {
                    device: device(16),
                    ..valid
                },
                "the micromap belongs to another device",
            ),
            (
                BuildTargetFacts {
                    scratch: Region {
                        device: device(16),
                        ..valid.scratch
                    },
                    ..valid
                },
                "the scratch buffer belongs to another device",
            ),
            (
                BuildTargetFacts {
                    scratch: region(32, BufferUsage::COPY_SOURCE),
                    ..valid
                },
                "the scratch buffer does not have the use UNORDERED_ACCESS",
            ),
            (
                BuildTargetFacts {
                    scratch: Region {
                        memory: MemoryType::Upload,
                        ..valid.scratch
                    },
                    ..valid
                },
                "DeviceLocal memory",
            ),
            (
                BuildTargetFacts {
                    scratch_is_input: true,
                    ..valid
                },
                "the scratch buffer is also",
            ),
            (
                BuildTargetFacts {
                    empty: false,
                    ..valid
                },
                "built at most once",
            ),
        ] {
            assert_invalid(
                check_build_target(&facts, device(8)),
                Operation::BuildMicromap,
                fragment,
            );
        }
        let sizes = |micromap, scratch| MicromapSizes { micromap, scratch };
        check_build_sizes(&valid, &sizes(64, 32)).expect("both sizes fit exactly");
        for (sizes, fragment) in [
            (sizes(65, 32), "the micromap has 64 bytes"),
            (sizes(64, 33), "the scratch buffer has 32 bytes"),
        ] {
            assert_invalid(
                check_build_sizes(&valid, &sizes),
                Operation::BuildMicromap,
                fragment,
            );
        }
    }

    #[test]
    fn check_build_addresses_needs_the_alignment_of_each_device_type() {
        for (device_type, data, triangles) in
            [(DeviceType::Vulkan, 256, 256), (DeviceType::Cuda, 128, 8)]
        {
            let check = |data, triangles| check_build_addresses(device_type, data, triangles);
            check(data, triangles).expect("the smallest aligned addresses");
            check(3 * data, 5 * triangles).expect("odd multiples");
            for (result, fragment) in [
                (check(data / 2, triangles), "the data buffer has"),
                (check(data + 1, triangles), "the data buffer has"),
                (
                    check(data, triangles / 2),
                    "the buffer of the triangle records has",
                ),
                (
                    check(data, triangles + 1),
                    "the buffer of the triangle records has",
                ),
            ] {
                assert_invalid(result, Operation::BuildMicromap, fragment);
            }
        }
    }

    #[test]
    fn a_micromap_counts_as_built_only_after_the_submission_of_its_one_build() {
        let usage = [two_state(3, 1)];
        let state = SharedMicromapState::default();
        assert!(matches!(*state.borrow(), MicromapState::Empty));
        let mut recording = Recording::default();
        recording.record_micromap(MicromapBuild::record(&state, usage.into()));
        assert!(matches!(*state.borrow(), MicromapState::Recorded));
        recording.apply();
        assert!(matches!(&*state.borrow(), MicromapState::Built(built) if **built == usage));
    }

    #[test]
    fn a_dropped_recording_leaves_its_micromap_recorded() {
        let state = SharedMicromapState::default();
        let mut recording = Recording::default();
        recording.record_micromap(MicromapBuild::record(&state, [two_state(1, 0)].into()));
        drop(recording);
        assert!(matches!(*state.borrow(), MicromapState::Recorded));
    }

    fn micromap(log: &Log, name: &'static str) -> LinkedMicromap {
        let raw = FakeMicromap::create(log, name);
        // SAFETY: the new fake micromap carries one reference, which `adopt`
        // takes.
        LinkedMicromap(unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null"))
    }

    /// The facts of a linear link of three triangles to the entries 1 to 3 of
    /// a micromap of four.
    fn linear(micromap: LinkedMicromap) -> LinkFacts {
        LinkFacts {
            micromap,
            device: device(8),
            histogram: Some([two_state(2, 0), four_state(2, 1)].as_slice().into()),
            usage: vec![two_state(1, 0), four_state(2, 1)],
            base: 1,
            indices: None,
            index_values: None,
            triangle_count: None,
        }
    }

    /// The facts of a link of three triangles, one of them with a special
    /// index, through the index buffer 32.
    fn indexed(micromap: LinkedMicromap) -> LinkFacts {
        LinkFacts {
            usage: vec![four_state(2, 1)],
            base: 0,
            indices: Some((
                region(12, BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT),
                buffer(32),
            )),
            ..linear(micromap)
        }
    }

    #[test]
    fn check_link_refuses_each_invalid_field_of_a_link() {
        let log = Log::new();
        let raw = micromap(&log, "micromap");
        let check = |facts: &LinkFacts| check_link(facts, 3, device(8), LINK);
        for facts in [linear(raw.clone()), indexed(raw.clone())] {
            check(&facts).expect("valid");
            for (facts, fragment) in [
                (
                    LinkFacts {
                        device: device(16),
                        ..facts.clone()
                    },
                    "the micromap belongs to another device",
                ),
                (
                    LinkFacts {
                        histogram: None,
                        ..facts.clone()
                    },
                    "the micromap is not built",
                ),
                (
                    LinkFacts {
                        triangle_count: Some(2),
                        ..facts.clone()
                    },
                    "is for 2 triangles, and the geometry has 3",
                ),
                (
                    LinkFacts {
                        usage: Vec::new(),
                        ..facts.clone()
                    },
                    "the usage of the micromap link is empty",
                ),
                (
                    LinkFacts {
                        usage: vec![two_state(3, 1)],
                        ..facts.clone()
                    },
                    "the level 1 of TwoState, which no entry",
                ),
                (
                    LinkFacts {
                        usage: vec![two_state(4, 0)],
                        ..facts
                    },
                    "counts 4 triangles of a geometry of 3",
                ),
            ] {
                assert_invalid(check(&facts), LINK, fragment);
            }
        }
        for (facts, fragment) in [
            (
                LinkFacts {
                    usage: vec![two_state(2, 0)],
                    ..linear(raw.clone())
                },
                "without indices counts 2 triangles of a geometry of 3",
            ),
            (
                LinkFacts {
                    base: 2,
                    ..linear(raw.clone())
                },
                "the entries up to 5 of a micromap of 4",
            ),
            (
                LinkFacts {
                    base: u32::MAX,
                    ..linear(raw.clone())
                },
                "of a micromap of 4",
            ),
            (
                LinkFacts {
                    indices: Some((
                        region(11, BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT),
                        buffer(32),
                    )),
                    ..indexed(raw.clone())
                },
                "3 elements of the indices of the micromap link",
            ),
            (
                LinkFacts {
                    indices: Some((region(12, BufferUsage::INDEX_BUFFER), buffer(32))),
                    ..indexed(raw.clone())
                },
                "the index buffer of the micromap link does not have the use",
            ),
        ] {
            assert_invalid(check(&facts), LINK, fragment);
        }
    }

    #[test]
    fn a_link_from_data_needs_a_micromap_built_from_the_same_data() {
        let source: Rc<[MicromapUsage]> = [two_state(1, 0)].into();
        let equal: Rc<[MicromapUsage]> = [two_state(1, 0)].into();
        check_source(Some(&Rc::clone(&source)), &source).expect("the same data");
        assert_invalid(
            check_source(Some(&equal), &source),
            Operation::LinkOpacityMicromap,
            "was not built from the data",
        );
        assert_invalid(
            check_source(None, &source),
            Operation::LinkOpacityMicromap,
            "is not built",
        );
    }

    #[test]
    fn a_link_equals_only_a_link_of_the_same_micromap_usage_base_and_indexing() {
        let log = Log::new();
        let raw = micromap(&log, "micromap");
        let shape = |facts: LinkFacts| check_link(&facts, 3, device(8), LINK).expect("valid");
        let link = LinkFacts {
            base: 0,
            ..linear(raw.clone())
        };
        let kept = shape(link.clone());
        assert_eq!(kept, shape(link.clone()));
        for other in [
            LinkFacts {
                micromap: micromap(&log, "other"),
                ..link.clone()
            },
            LinkFacts {
                usage: vec![two_state(2, 0), four_state(1, 1)],
                ..link.clone()
            },
            LinkFacts {
                base: 1,
                ..link.clone()
            },
            LinkFacts {
                indices: indexed(raw).indices,
                ..link
            },
        ] {
            let other = shape(other);
            assert_ne!(kept, other, "{other:?}");
        }
    }

    #[test]
    fn the_raw_build_holds_each_field() {
        let usage = [two_state(3, 1), four_state(5, 2)];
        let build = RawBuild::new(
            buffer(32),
            buffer(64),
            &usage,
            MicromapBuildFlags::PREFER_FAST_TRACE,
            Operation::BuildMicromap,
        )
        .expect("fits");
        let moved = Box::new(build);
        let desc = moved.desc();
        assert_eq!(desc.r#type, slang_rhi_sys::MicromapType::Opacity);
        assert_eq!(
            desc.flags,
            slang_rhi_sys::MicromapBuildFlags::PreferFastTrace
        );
        assert_eq!(desc.dataBuffer.buffer, buffer(32).as_ptr());
        assert_eq!(desc.dataBuffer.offset, 0);
        assert_eq!(desc.descriptorBuffer.buffer, buffer(64).as_ptr());
        assert_eq!(desc.descriptorBuffer.offset, 0);
        assert_eq!(desc.descriptorStride, 8);
        // SAFETY: `desc` points to the histogram of `moved`, which lives and
        // has `histogramCount` elements.
        let histogram = unsafe {
            std::slice::from_raw_parts(
                desc.histogram,
                usize::try_from(desc.histogramCount).expect("fits"),
            )
        };
        assert_eq!(fields(histogram), [(3, 1, 1), (5, 2, 2)]);
    }

    fn fields(counts: &[MicromapUsageCount]) -> Vec<(u32, u32, u32)> {
        counts
            .iter()
            .map(|count| (count.count, count.subdivisionLevel, count.format))
            .collect()
    }

    /// Reads the link that `next` points to and its usage counts.
    ///
    /// # Safety
    ///
    /// `next` is a pointer that a live [`RawLinks`] returned for a geometry
    /// with a link. Breaking this is undefined behaviour.
    unsafe fn read_link(
        next: *const c_void,
    ) -> (AccelerationStructureMicromapLink, Vec<(u32, u32, u32)>) {
        // SAFETY: the caller guarantees that `next` points to a live link.
        let desc = unsafe { &*next.cast::<AccelerationStructureOpacityMicromapDesc>() };
        assert_eq!(
            desc.structType,
            slang_rhi_sys::StructType::AccelerationStructureOpacityMicromapDesc
        );
        assert!(desc.next.is_null());
        // SAFETY: a link of a live `RawLinks` points to `usageCount` live
        // counts.
        let counts = unsafe {
            std::slice::from_raw_parts(
                desc.link.usageCounts,
                usize::try_from(desc.link.usageCount).expect("fits"),
            )
        };
        (desc.link, fields(counts))
    }

    #[test]
    fn the_raw_links_hold_each_field_and_stay_valid_when_they_move() {
        let log = Log::new();
        let (first, second) = (micromap(&log, "first"), micromap(&log, "second"));
        let facts = [
            Some(linear(first.clone())),
            None,
            Some(LinkFacts {
                base: 7,
                ..indexed(second.clone())
            }),
        ];
        let links = RawLinks::new(facts.iter().map(Option::as_ref), LINK).expect("fits");
        let pointers = [links.next(0), links.next(1), links.next(2), links.next(3)];
        let moved = Box::new(links);
        assert!(pointers[1].is_null());
        assert!(pointers[3].is_null());

        // SAFETY: `moved` lives and has a link for the geometry 0.
        let (link, counts) = unsafe { read_link(pointers[0]) };
        assert_eq!(link.micromap, first.0.as_ptr());
        assert_eq!(link.indexingMode, MicromapIndexingMode::Linear);
        assert!(link.indexBuffer.buffer.is_null());
        assert_eq!(link.indexFormat, MicromapIndexFormat::None);
        assert_eq!((link.indexStride, link.baseMicromapIndex), (0, 1));
        assert_eq!(counts, [(1, 0, 1), (2, 1, 2)]);

        // SAFETY: `moved` lives and has a link for the geometry 2.
        let (link, counts) = unsafe { read_link(pointers[2]) };
        assert_eq!(link.micromap, second.0.as_ptr());
        assert_eq!(link.indexingMode, MicromapIndexingMode::Indexed);
        assert_eq!(link.indexBuffer.buffer, buffer(32).as_ptr());
        assert_eq!(link.indexBuffer.offset, 0);
        assert_eq!(link.indexFormat, MicromapIndexFormat::Uint32);
        assert_eq!((link.indexStride, link.baseMicromapIndex), (4, 7));
        assert_eq!(counts, [(2, 1, 2)]);
        drop(moved);
    }

    /// The facts of a geometry of three triangles with `link`.
    fn triangles_with(link: Option<LinkFacts>) -> InputFacts {
        InputFacts::Triangles(vec![TriangleFacts {
            vertices: region(108, BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT),
            offset: 0,
            stride: 12,
            count: 9,
            indices: None,
            flags: AccelerationStructureGeometryFlags::empty(),
            micromap: link,
        }])
    }

    /// Returns the result of the check of a build of three triangles with
    /// `link`, which updates the contents `source` in place when it is given.
    fn check_build_with(link: Option<LinkFacts>, source: Option<Shape>) -> Result<Shape> {
        check_bottom_level_build(triangles_with(link), source)
    }

    #[test]
    fn check_build_takes_an_update_only_with_the_link_of_the_build_of_the_source() {
        let log = Log::new();
        let raw = micromap(&log, "micromap");
        let linear = LinkFacts {
            base: 0,
            ..linear(raw.clone())
        };
        let indexed = LinkFacts {
            indices: indexed(raw).indices,
            ..linear.clone()
        };
        for (link, other_indexing) in [(&linear, &indexed), (&indexed, &linear)] {
            let built = check_build_with(Some(link.clone()), None).expect("a valid build");
            let update = check_build_with(Some(link.clone()), Some(built.clone()))
                .expect("an update with the same link");
            assert_eq!(update, built);
            for (change, other) in [
                (
                    "another micromap",
                    Some(LinkFacts {
                        micromap: micromap(&log, "other"),
                        ..link.clone()
                    }),
                ),
                (
                    "another usage",
                    Some(LinkFacts {
                        usage: vec![two_state(2, 0), four_state(1, 1)],
                        ..link.clone()
                    }),
                ),
                (
                    "another base",
                    Some(LinkFacts {
                        base: 1,
                        ..link.clone()
                    }),
                ),
                ("the other indexing", Some(other_indexing.clone())),
                ("no link", None),
            ] {
                let changed = check_build_with(other.clone(), None)
                    .unwrap_or_else(|error| panic!("a build with {change}: {error}"));
                for (result, direction) in [
                    (check_build_with(other, Some(built.clone())), "to"),
                    (check_build_with(Some(link.clone()), Some(changed)), "from"),
                ] {
                    let Err(error) = result else {
                        panic!("an update {direction} {change} is accepted");
                    };
                    assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{change}");
                    assert_eq!(error.operation(), LINK, "{change}");
                    let text = error.to_string();
                    assert!(
                        text.contains("their links to micromaps"),
                        "{change}: {text}"
                    );
                }
            }
        }
    }

    #[test]
    fn check_build_takes_an_update_only_with_the_index_values_of_the_link_of_the_source() {
        let log = Log::new();
        let raw = indexed(micromap(&log, "micromap"));
        let with_values = |values: [u32; 3]| LinkFacts {
            index_values: Some(values.into()),
            ..raw.clone()
        };
        let special = OpacityMicromapSpecialIndex::FullyOpaque.to_bits();
        let data = with_values([2, special, 3]);
        for (source, taken, refused) in [
            (
                &data,
                vec![data.clone(), with_values([2, special, 3])],
                vec![
                    with_values([3, special, 2]),
                    with_values([2, 3, special]),
                    raw.clone(),
                ],
            ),
            (&raw, vec![raw.clone()], vec![data.clone()]),
        ] {
            let built = check_build_with(Some(source.clone()), None).expect("a valid build");
            for link in taken {
                check_build_with(Some(link), Some(built.clone())).expect("the same index values");
            }
            for link in refused {
                check_build_with(Some(link.clone()), None).expect("a valid build of its own");
                assert_invalid(
                    check_build_with(Some(link), Some(built.clone())),
                    LINK,
                    "the index values of linear swept spheres and of links to micromaps",
                );
            }
        }
    }

    #[test]
    fn a_build_on_cuda_takes_a_base_only_with_indices() {
        let log = Log::new();
        let raw = micromap(&log, "micromap");
        let first = LinkFacts {
            base: 0,
            ..linear(raw.clone())
        };
        let based = linear(raw.clone());
        let based_indices = LinkFacts {
            base: 1,
            ..indexed(raw)
        };
        for device_type in [DeviceType::Vulkan, DeviceType::Cuda] {
            let info = DeviceInfo::offering_geometry(device_type);
            let check = |link: &LinkFacts| {
                check_supported(&triangles_with(Some(link.clone())), &info, LINK)
            };
            check(&first).expect("the base 0");
            check(&based_indices).expect("a base with indices");
            if device_type == DeviceType::Vulkan {
                check(&based).expect("Vulkan takes a base");
                continue;
            }
            let error = check(&based).expect_err("OptiX takes no base");
            assert_eq!(error.kind(), ErrorKind::Unsupported);
            assert_eq!(error.operation(), LINK);
            assert!(
                error.to_string().contains("starts at the entry 1"),
                "{error}"
            );
        }
    }

    /// Returns the contents of a build of three triangles that link
    /// `micromap`.
    fn linked(micromap: LinkedMicromap) -> Built {
        let link = check_link(&linear(micromap), 3, device(8), LINK).expect("valid");
        let shape = Shape::Triangles(vec![TriangleShape {
            micromap: Some(link),
            ..plain_shape()
        }]);
        Built::new(shape, AccelerationStructureBuildFlags::ALLOW_UPDATE, None)
    }

    fn plain_shape() -> TriangleShape {
        TriangleShape {
            vertex_count: 9,
            index_count: None,
            flags: AccelerationStructureGeometryFlags::empty(),
            micromap: None,
        }
    }

    #[test]
    fn triangles_need_the_pipeline_flag_when_any_geometry_links_a_micromap() {
        let log = Log::new();
        let link = check_link(&linear(micromap(&log, "micromap")), 3, device(8), LINK);
        let linked = TriangleShape {
            micromap: Some(link.expect("valid")),
            ..plain_shape()
        };
        for (geometries, needed) in [
            (
                vec![plain_shape(), plain_shape()],
                RayTracingPipelineFlags::empty(),
            ),
            (
                vec![linked.clone()],
                RayTracingPipelineFlags::OPACITY_MICROMAPS,
            ),
            (
                vec![plain_shape(), linked],
                RayTracingPipelineFlags::OPACITY_MICROMAPS,
            ),
        ] {
            assert_eq!(Shape::Triangles(geometries).needed_flags(), needed);
        }
    }

    #[test]
    fn an_entry_of_a_table_that_names_a_linked_micromap_needs_the_pipeline_flag() {
        let log = Log::new();
        let state = SharedState::default();
        state.borrow_mut().built = Some(Rc::new(linked(micromap(&log, "micromap"))));
        let raw = FakeAccelerationStructure::create(&log, "bottom");
        // SAFETY: the new fake structure carries one reference, which `adopt`
        // takes.
        let structure = unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null");
        let bottom = Retained { structure, state };
        let raw = FakeAccelerationStructure::create(&log, "top");
        let top = StateProbe::default();
        top.build_with(RayTracingPipelineFlags::empty(), &[bottom])
            .apply();
        // SAFETY: as above.
        let entry = top.retained(unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null"));
        let trace = |flags| {
            let mut recording = Recording::default();
            recording.retain_entries([&entry].into_iter());
            recording.mark_entries_traced(flags);
            check_reads(&[recording])
        };
        trace(RayTracingPipelineFlags::OPACITY_MICROMAPS).expect("the pipeline has the flag");
        let error = trace(RayTracingPipelineFlags::SPHERES).expect_err("it lacks the flag");
        assert_eq!(error.operation(), Operation::Submit);
        assert!(error.to_string().contains("OPACITY_MICROMAPS"), "{error}");
    }

    #[test]
    fn a_structure_keeps_the_index_values_of_a_link_only_for_updates() {
        let log = Log::new();
        let facts = LinkFacts {
            index_values: Some([0, 1, 0].into()),
            ..indexed(micromap(&log, "micromap"))
        };
        let link = check_link(&facts, 3, device(8), LINK).expect("valid");
        let shape = |index_values| {
            Shape::Triangles(vec![TriangleShape {
                micromap: Some(LinkShape {
                    index_values,
                    ..link.clone()
                }),
                ..plain_shape()
            }])
        };
        let full = shape(link.index_values.clone());
        assert_eq!(
            full.clone()
                .kept_after(AccelerationStructureBuildFlags::ALLOW_UPDATE),
            full
        );
        let kept = full.kept_after(AccelerationStructureBuildFlags::ALLOW_COMPACTION);
        assert_eq!(kept, shape(None));
    }

    #[test]
    fn the_two_state_flag_of_an_instance_needs_opacity_micromaps() {
        let forced = AccelerationStructureInstanceFlags::FORCE_OPACITY_MICROMAP_2_STATE;
        let other = AccelerationStructureInstanceFlags::FORCE_OPAQUE;
        let offered = DeviceInfo::offering_geometry(DeviceType::Vulkan);
        let lacking = DeviceInfo::without_features(DeviceType::Vulkan);
        check_instance_flags([other, forced], &offered).expect("the device has micromaps");
        check_instance_flags([other], &lacking).expect("no flag of micromaps");
        let error = check_instance_flags([other, other | forced], &lacking)
            .expect_err("the device has no micromaps");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert_eq!(error.operation(), Operation::CreateInstanceBuffer);
        assert!(
            error.to_string().contains("feature OpacityMicromap,"),
            "{error}"
        );
    }

    /// Submits a command that gives the structure of `state` the contents
    /// `built`, from those of `source` when it is given.
    fn submit(state: &SharedState, built: Built, source: Option<&SharedState>) {
        let mut recording = Recording::default();
        recording.record(
            NonNull::dangling(),
            StateUpdate {
                state: Rc::clone(state),
                built,
                bottom_levels: BottomLevels::Read(Vec::new()),
                query: None,
                source: source.map(SourceRead::of),
            },
        );
        recording.apply();
    }

    fn is_freed(log: &Log, name: &'static str) -> bool {
        log.events().contains(&Event::freed(name))
    }

    #[test]
    fn a_structure_and_its_copy_keep_a_linked_micromap_until_both_are_gone_or_rebuilt() {
        let log = Log::new();
        let (source, copy) = (SharedState::default(), SharedState::default());
        submit(&source, linked(micromap(&log, "micromap")), None);
        assert!(!is_freed(&log, "micromap"));

        let contents = source.borrow().built.as_deref().cloned().expect("built");
        submit(&source, contents.clone(), Some(&source));
        assert!(!is_freed(&log, "micromap"));
        submit(&copy, contents, Some(&source));

        submit(&source, linked(micromap(&log, "other")), None);
        assert!(!is_freed(&log, "micromap"));
        drop(copy);
        assert!(is_freed(&log, "micromap"));

        assert!(!is_freed(&log, "other"));
        drop(source);
        assert!(is_freed(&log, "other"));
    }

    #[test]
    fn a_dropped_build_of_a_structure_releases_the_linked_micromap() {
        let log = Log::new();
        let state = SharedState::default();
        let mut recording = Recording::default();
        recording.record(
            NonNull::dangling(),
            StateUpdate {
                state: Rc::clone(&state),
                built: linked(micromap(&log, "micromap")),
                bottom_levels: BottomLevels::Read(Vec::new()),
                query: None,
                source: None,
            },
        );
        assert!(!is_freed(&log, "micromap"));
        drop(recording);
        assert!(is_freed(&log, "micromap"));
        assert!(state.borrow().built.is_none());
    }

    #[cfg(feature = "cpu")]
    mod ffi {
        use super::super::super::ffi::{SIZES as SIZES_OF_STRUCTURE, structure};
        use super::super::super::{
            AccelerationStructureBuildDesc, AccelerationStructureBuildInputTriangles,
            AccelerationStructureBuildInputs, RawInputs,
        };
        use super::*;
        use crate::fake::{NativeMicromapBuild, cpu_buffer, cpu_device, fake_buffer, fake_encoder};
        use crate::{MicromapEntry, OpacityMicromapIndex};

        fn data(device: &Device) -> MicromapData {
            MicromapData::of_buffers(
                cpu_buffer(device, 64),
                cpu_buffer(device, 64),
                device.clone(),
                &[
                    (0, OpacityMicromapFormat::TwoState),
                    (1, OpacityMicromapFormat::FourState),
                    (1, OpacityMicromapFormat::FourState),
                    (0, OpacityMicromapFormat::TwoState),
                ],
            )
        }

        /// A micromap over a fake whose build of `desc` is recorded in the
        /// returned recording.
        fn recorded(
            device: &Device,
            log: &Log,
            desc: &MicromapBuildDesc<'_>,
        ) -> (Micromap, Recording) {
            let micromap = Micromap {
                raw: micromap(log, "micromap").0,
                device: device.clone(),
                size: 64,
                state: SharedMicromapState::default(),
            };
            let mut recording = Recording::default();
            recording.record_micromap(MicromapBuild::record(&micromap.state, desc.histogram()));
            (micromap, recording)
        }

        #[test]
        fn the_raw_build_names_the_buffers_and_the_histogram_of_the_data() {
            let device = cpu_device();
            let data = data(&device);
            let desc = MicromapBuildDesc::from_data(&data)
                .with_flags(MicromapBuildFlags::PREFER_FAST_BUILD);
            let raw = desc.to_raw(Operation::BuildMicromap).expect("fits");
            let (bits, triangles, _) = data.build_inputs();
            let raw_desc = raw.desc();
            assert_eq!(raw_desc.dataBuffer.buffer, bits.as_non_null().as_ptr());
            assert_eq!(
                raw_desc.descriptorBuffer.buffer,
                triangles.as_non_null().as_ptr()
            );
            assert_eq!(fields(&raw.histogram), [(2, 0, 1), (2, 1, 2)]);
            assert_eq!(raw_desc.histogramCount, 2);
            assert_eq!(
                raw_desc.flags,
                slang_rhi_sys::MicromapBuildFlags::PreferFastBuild
            );
        }

        #[test]
        fn a_link_of_data_needs_the_submitted_build_of_the_same_data() {
            let device = cpu_device();
            let log = Log::new();
            let (own, other) = (data(&device), data(&device));
            let link = OpacityMicromapLinkData::linear(&own, 1, 3).expect("the entries exist");
            let desc = MicromapBuildDesc::from_data(&own);
            let (micromap, recording) = recorded(&device, &log, &desc);
            let refused = |micromap: &Micromap, fragment: &str| {
                let error = OpacityMicromapLink::from_data(micromap, &link).expect_err(fragment);
                assert_eq!(error.kind(), ErrorKind::InvalidArgument);
                assert_eq!(error.operation(), Operation::LinkOpacityMicromap);
                assert!(error.to_string().contains(fragment), "{error}");
            };
            refused(&micromap, "is not built");
            recording.apply();
            OpacityMicromapLink::from_data(&micromap, &link).expect("built from the same data");

            let desc = MicromapBuildDesc::from_data(&other);
            let (foreign, recording) = recorded(&device, &log, &desc);
            recording.apply();
            refused(&foreign, "was not built from the data");
            // SAFETY: the test makes no native call with the description.
            let raw = unsafe { MicromapBuildDesc::new(desc.data, desc.triangles, desc.usage) };
            let (unknown, recording) = recorded(&device, &log, &raw);
            recording.apply();
            refused(&unknown, "was not built from the data");
        }

        #[test]
        fn the_raw_triangles_point_to_the_link_of_their_own_geometry() {
            let device = cpu_device();
            let log = Log::new();
            let own = data(&device);
            let (micromap, recording) =
                recorded(&device, &log, &MicromapBuildDesc::from_data(&own));
            recording.apply();
            let link = OpacityMicromapLinkData::linear(&own, 1, 3).expect("the entries exist");
            drop(own);
            let linear = OpacityMicromapLink::from_data(&micromap, &link).expect("the same data");
            let (vertices, indices) = (cpu_buffer(&device, 256), cpu_buffer(&device, 64));
            let usage = [four_state(2, 1)];
            // SAFETY: the test makes no native call with the link.
            let indexed = unsafe { OpacityMicromapLink::new(&micromap, &usage, 1) };
            // SAFETY: the test makes no native call with the link.
            let indexed = unsafe { indexed.with_indices(&indices) };
            let plain = AccelerationStructureBuildInputTriangles::new(&vertices, 9);
            let geometries = [
                plain.with_opacity_micromap(linear),
                plain,
                plain.with_opacity_micromap(indexed),
            ];
            let inputs = AccelerationStructureBuildInputs::Triangles(&geometries);
            let raw = Box::new(RawInputs::new(&inputs, LINK).expect("fits"));
            let next: Vec<*const c_void> = raw
                .inputs
                .iter()
                .map(|input| {
                    // SAFETY: the inputs are those of triangles.
                    let triangles = unsafe { input.anon0.triangles };
                    assert_eq!(triangles.vertexCount, 9);
                    triangles.next
                })
                .collect();
            assert!(next[1].is_null());
            // SAFETY: `raw` lives and has a link for the geometry 0.
            let (link, counts) = unsafe { read_link(next[0]) };
            assert_eq!(link.micromap, micromap.raw.as_ptr());
            assert_eq!(link.indexingMode, MicromapIndexingMode::Linear);
            assert_eq!(link.baseMicromapIndex, 1);
            assert_eq!(counts, [(2, 1, 2), (1, 0, 1)]);
            // SAFETY: `raw` lives and has a link for the geometry 2.
            let (link, counts) = unsafe { read_link(next[2]) };
            assert_eq!(link.indexingMode, MicromapIndexingMode::Indexed);
            assert_eq!(link.indexBuffer.buffer, indices.as_non_null().as_ptr());
            assert_eq!(link.baseMicromapIndex, 1);
            assert_eq!(counts, [(2, 1, 2)]);
            assert!(inputs.buffers().contains(&indices.as_non_null()));
        }

        #[test]
        fn a_link_of_data_carries_the_values_of_its_indices_and_a_raw_one_none() {
            let device = cpu_device();
            let log = Log::new();
            let own = data(&device);
            let (micromap, recording) =
                recorded(&device, &log, &MicromapBuildDesc::from_data(&own));
            recording.apply();
            let buffer = cpu_buffer(&device, 64);
            let indices = OpacityMicromapLinkData::of_buffer(&own, buffer.clone(), &[3, 0])
                .expect("the entries exist");
            let link = OpacityMicromapLink::from_data(&micromap, &indices).expect("the same data");
            assert_eq!(link.index_buffer(), Some(buffer.as_non_null()));
            assert_eq!(link.facts().index_values.as_deref(), Some(&[3, 0][..]));
            // SAFETY: the test makes no native call with the link.
            let raw = unsafe { link.with_indices(&buffer) };
            assert_eq!(raw.index_buffer(), Some(buffer.as_non_null()));
            assert_eq!(raw.facts().index_values, None);
            let linear = OpacityMicromapLinkData::linear(&own, 0, 1).expect("the entry exists");
            let linear = OpacityMicromapLink::from_data(&micromap, &linear).expect("the same data");
            assert_eq!(linear.facts().index_values, None);
        }

        #[test]
        fn a_recorded_build_keeps_the_index_values_of_a_link_only_for_updates() {
            let (log, device) = (Log::new(), cpu_device());
            let own = data(&device);
            let (micromap, recording) =
                recorded(&device, &log, &MicromapBuildDesc::from_data(&own));
            recording.apply();
            let input = BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT;
            let storage = BufferUsage::UNORDERED_ACCESS;
            let vertices = fake_buffer(&log, &device, "vertices", None, (72, input));
            let indices = fake_buffer(&log, &device, "indices", None, (8, input));
            let scratch = fake_buffer(&log, &device, "scratch", None, (128, storage));
            let link = OpacityMicromapLinkData::of_buffer(&own, indices, &[3, 0])
                .expect("the entries exist");
            let link = OpacityMicromapLink::from_data(&micromap, &link).expect("the same data");
            let geometry = [AccelerationStructureBuildInputTriangles::new(&vertices, 6)
                .with_opacity_micromap(link)];
            let inputs = AccelerationStructureBuildInputs::Triangles(&geometry);
            let info = DeviceInfo::offering_geometry(DeviceType::Vulkan);
            let encoder = fake_encoder(&log, &device);
            for (flags, kept) in [
                (AccelerationStructureBuildFlags::ALLOW_COMPACTION, None),
                (
                    AccelerationStructureBuildFlags::ALLOW_UPDATE,
                    Some(&[3, 0][..]),
                ),
            ] {
                let destination = structure(&log, &device, 256);
                let desc = AccelerationStructureBuildDesc::new(&destination, inputs, &scratch)
                    .with_flags(flags);
                encoder
                    .record_build(&desc, &info, |_, _| Ok(SIZES_OF_STRUCTURE))
                    .expect("a valid build");
                encoder.recording().take().apply();
                let state = destination.state.borrow();
                let built = state.built.as_ref().expect("the build was submitted");
                let Shape::Triangles(geometries) = &built.shape else {
                    panic!("the build has triangles: {built:?}");
                };
                let [geometry] = &geometries[..] else {
                    panic!("the build has one geometry: {built:?}");
                };
                let link = geometry.micromap.as_ref().expect("the geometry has a link");
                assert_eq!(link.index_values.as_deref(), kept, "{flags:?}");
            }
        }

        #[test]
        fn a_device_without_micromaps_refuses_each_use() {
            let device = cpu_device();
            let log = Log::new();
            let data = data(&device);
            let desc = MicromapBuildDesc::from_data(&data);
            let entry = MicromapEntry {
                subdivision_level: 0,
                format: OpacityMicromapFormat::TwoState,
                data: &[1],
            };
            let (micromap, recording) = recorded(&device, &log, &desc);
            recording.apply();
            let link = OpacityMicromapLinkData::linear(&data, 0, 1).expect("the entry exists");
            let link = OpacityMicromapLink::from_data(&micromap, &link).expect("the same data");
            let vertices = cpu_buffer(&device, 64);
            let geometry = [AccelerationStructureBuildInputTriangles::new(&vertices, 3)
                .with_opacity_micromap(link)];
            let facts = InputFacts::of(&AccelerationStructureBuildInputs::Triangles(&geometry));
            for (error, operation) in [
                (
                    MicromapData::new(&device, &[entry]).err(),
                    Operation::CreateMicromapData,
                ),
                (
                    device.micromap_sizes(&desc).err(),
                    Operation::GetMicromapSizes,
                ),
                (device.create_micromap(64).err(), Operation::CreateMicromap),
                (check_supported(&facts, device.info(), LINK).err(), LINK),
                (
                    fake_encoder(&log, &device)
                        .build_micromap(&desc, &micromap, &vertices)
                        .err(),
                    Operation::BuildMicromap,
                ),
            ] {
                let error = error.expect("the CPU device has no micromaps");
                assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
                assert_eq!(error.operation(), operation, "{error}");
                assert!(
                    error.to_string().contains("feature OpacityMicromap,"),
                    "{error}"
                );
            }
        }

        const SIZES: MicromapSizes = MicromapSizes {
            micromap: 64,
            scratch: 32,
        };

        /// The arguments of one build over fake objects.
        struct Build<'a> {
            data: &'a Buffer,
            records: &'a Buffer,
            micromap: &'a Micromap,
            scratch: &'a Buffer,
            info: &'a DeviceInfo,
            sizes: Result<MicromapSizes>,
        }

        impl Build<'_> {
            fn record(self, encoder: &CommandEncoder) -> Result<()> {
                let usage = [two_state(2, 1), four_state(1, 0)];
                // SAFETY: the fake encoder reads neither buffer.
                let desc = unsafe { MicromapBuildDesc::new(self.data, self.records, &usage) }
                    .with_flags(MicromapBuildFlags::PREFER_FAST_TRACE);
                encoder.record_micromap_build(&desc, self.micromap, self.scratch, self.info, |_| {
                    self.sizes
                })
            }
        }

        fn empty_micromap(log: &Log, device: &Device, size: u64) -> Micromap {
            Micromap {
                raw: micromap(log, "micromap").0,
                device: device.clone(),
                size,
                state: SharedMicromapState::default(),
            }
        }

        fn builds(log: &Log) -> Vec<Event> {
            log.events()
                .into_iter()
                .filter(|event| matches!(event, Event::BuildMicromap { .. }))
                .collect()
        }

        #[test]
        fn a_build_reaches_the_encoder_with_its_inputs_destination_and_scratch() {
            let (log, device) = (Log::new(), cpu_device());
            let encoder = fake_encoder(&log, &device);
            let micromap = empty_micromap(&log, &device, SIZES.micromap);
            let input = BufferUsage::MICROMAP_BUILD_INPUT;
            let data = fake_buffer(&log, &device, "data", Some(256), (64, input));
            let records = fake_buffer(&log, &device, "records", Some(512), (24, input));
            let storage = BufferUsage::UNORDERED_ACCESS;
            let scratch = fake_buffer(&log, &device, "scratch", Some(4), (32, storage));
            let info = DeviceInfo::offering_geometry(DeviceType::Vulkan);
            let build = || Build {
                data: &data,
                records: &records,
                micromap: &micromap,
                scratch: &scratch,
                info: &info,
                sizes: Ok(SIZES),
            };
            build().record(&encoder).expect("a valid build");
            let recorded = [Event::BuildMicromap {
                object: "encoder",
                build: NativeMicromapBuild {
                    data: ("data", 0),
                    records: ("records", 0),
                    record_stride: 8,
                    histogram: vec![[2, 1, 1], [1, 0, 2]],
                    flags: slang_rhi_sys::MicromapBuildFlags::PreferFastTrace,
                },
                destination: "micromap",
                scratch: ("scratch", 0),
            }];
            assert_eq!(builds(&log), recorded);
            assert_eq!(micromap.histogram(), None);
            assert!(scratch.handles().is_overwritten());
            assert!(!data.handles().is_overwritten());

            let error = build().record(&encoder).expect_err("a second build");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert!(error.to_string().contains("already recorded"), "{error}");
            assert_eq!(builds(&log), recorded);

            encoder.recording().take().apply();
            assert_eq!(
                micromap.histogram().as_deref(),
                Some(&[two_state(2, 1), four_state(1, 0)][..])
            );
        }

        #[test]
        fn a_refused_build_reaches_neither_the_encoder_nor_the_recording() {
            let (log, device) = (Log::new(), cpu_device());
            let encoder = fake_encoder(&log, &device);
            let offered = DeviceInfo::offering_geometry(DeviceType::Vulkan);
            let input = BufferUsage::MICROMAP_BUILD_INPUT;
            let storage = BufferUsage::UNORDERED_ACCESS;
            let buffer = |(address, size, usage)| {
                fake_buffer(&log, &device, "buffer", Some(address), (size, usage))
            };
            let (data, records) = (buffer((256, 64, input)), buffer((512, 24, input)));
            let (low_data, low_records) = (buffer((128, 64, input)), buffer((8, 24, input)));
            let shared = buffer((256, 64, input | storage));
            let (scratch, small_scratch) = (buffer((4, 32, storage)), buffer((4, 31, storage)));
            let micromap = empty_micromap(&log, &device, SIZES.micromap);
            let small = empty_micromap(&log, &device, SIZES.micromap - 1);
            let valid = || Build {
                data: &data,
                records: &records,
                micromap: &micromap,
                scratch: &scratch,
                info: &offered,
                sizes: Ok(SIZES),
            };
            for (build, fragment) in [
                (
                    Build {
                        data: &scratch,
                        ..valid()
                    },
                    "the data buffer does not have the use",
                ),
                (
                    Build {
                        scratch: &records,
                        ..valid()
                    },
                    "the scratch buffer does not have the use",
                ),
                (
                    Build {
                        data: &shared,
                        scratch: &shared,
                        ..valid()
                    },
                    "the scratch buffer is also the data buffer",
                ),
                (
                    Build {
                        data: &low_data,
                        ..valid()
                    },
                    "the data buffer has the device address 0x80",
                ),
                (
                    Build {
                        records: &low_records,
                        ..valid()
                    },
                    "the buffer of the triangle records has the device address 0x8",
                ),
                (
                    Build {
                        sizes: Err(Error::invalid(
                            Operation::BuildMicromap,
                            "the query of the sizes failed",
                        )),
                        ..valid()
                    },
                    "the query of the sizes failed",
                ),
                (
                    Build {
                        micromap: &small,
                        ..valid()
                    },
                    "the micromap has 63 bytes",
                ),
                (
                    Build {
                        scratch: &small_scratch,
                        ..valid()
                    },
                    "the scratch buffer has 31 bytes",
                ),
            ] {
                let destination = build.micromap;
                let error = build.record(&encoder).expect_err(fragment);
                assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
                assert_eq!(error.operation(), Operation::BuildMicromap, "{error}");
                assert!(error.to_string().contains(fragment), "{error}");
                assert_eq!(builds(&log), [], "{fragment}");
                encoder.recording().take().apply();
                assert!(
                    matches!(*destination.state.borrow(), MicromapState::Empty),
                    "{fragment}"
                );
            }
        }

        #[test]
        fn the_index_buffer_of_link_data_is_on_the_device_of_the_data() {
            let (device, other) = (cpu_device(), cpu_device());
            let data = data(&device);
            let error =
                OpacityMicromapLinkData::indexed(&other, &data, &[OpacityMicromapIndex::Entry(1)])
                    .expect_err("another device");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::CreateOpacityMicromapLinkData);
            assert!(
                error
                    .to_string()
                    .contains("the data of the micromap belongs to another device"),
                "{error}"
            );
        }

        #[test]
        fn the_index_buffer_of_link_data_needs_a_device_with_acceleration_structures() {
            let device = cpu_device();
            let data = data(&device);
            let error =
                OpacityMicromapLinkData::indexed(&device, &data, &[OpacityMicromapIndex::Entry(1)])
                    .expect_err("the CPU device has no such buffers");
            assert_eq!(error.kind(), ErrorKind::Unsupported);
            assert_eq!(error.operation(), Operation::CreateBuffer);
        }
    }
}
