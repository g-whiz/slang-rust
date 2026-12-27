use std::cell::{Cell, RefCell};
use std::fmt;
use std::marker::PhantomData;
use std::rc::Rc;

use crate::Device;
use crate::backend;
use crate::error::{Error, ErrorKind, Result};

pub(crate) const BUILD_BLAS: &str = "build a bottom-level acceleration structure";
pub(crate) const BUILD_TLAS: &str = "build a top-level acceleration structure";
pub(crate) const UPDATE: &str = "update an acceleration structure";
pub(crate) const COMPACT: &str = "compact an acceleration structure";

/// The bound of the identifier and of the offset of the hit group of an
/// instance, each of which the record of an instance holds in 24 bits.
const INSTANCE_FIELD_LIMIT: u32 = 1 << 24;

/// The transform of an instance that leaves its bottom-level structure where
/// it is.
const IDENTITY: [[f32; 4]; 3] = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
];

/// What the device of a [`Device`] offers of ray tracing, which
/// [`Device::ray_tracing_support`] returns.
///
/// With the feature `wgpu`, the device offers none of it, because ray
/// tracing needs the feature `rhi`.
///
/// The struct is non-exhaustive, so a later version can add parts of ray
/// tracing, and a program reads it through its methods.
///
/// # Examples
///
/// See the example of [`Tlas::new`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct RayTracingSupport {
    acceleration_structures: bool,
    pipelines: bool,
    ray_queries: bool,
}

impl RayTracingSupport {
    pub(crate) fn new(acceleration_structures: bool, pipelines: bool, ray_queries: bool) -> Self {
        Self {
            acceleration_structures,
            pipelines,
            ray_queries,
        }
    }

    /// Returns whether the device builds acceleration structures, which
    /// [`Blas::new`] and [`Tlas::new`] need.
    ///
    /// # Examples
    ///
    /// See the example of [`Tlas::new`].
    #[must_use]
    pub fn acceleration_structures(self) -> bool {
        self.acceleration_structures
    }

    /// Returns whether the device runs ray tracing pipelines.
    ///
    /// # Examples
    ///
    /// See the example of [`Tlas::new`].
    #[must_use]
    pub fn pipelines(self) -> bool {
        self.pipelines
    }

    /// Returns whether the device runs the ray queries of a kernel, which a
    /// kernel that uses an acceleration structure needs.
    ///
    /// # Examples
    ///
    /// See the example of [`Tlas::new`].
    #[must_use]
    pub fn ray_queries(self) -> bool {
        self.ray_queries
    }
}

/// An axis-aligned bounding box of a geometry of boxes, from its corner with
/// the smallest coordinates to its corner with the largest.
///
/// A ray that enters the box runs the intersection shader of the geometry,
/// which decides whether the ray hits what the box holds.
///
/// The struct is non-exhaustive, so a later version can add fields, and a
/// program creates one with [`Aabb::new`].
///
/// # Examples
///
/// See the example of [`BlasGeometry::aabbs`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Aabb {
    /// The x, y, and z coordinates of the corner with the smallest
    /// coordinates.
    pub min: [f32; 3],
    /// The x, y, and z coordinates of the corner with the largest
    /// coordinates.
    pub max: [f32; 3],
}

impl Aabb {
    /// Creates the box from the corner `min` to the corner `max`.
    ///
    /// # Examples
    ///
    /// See the example of [`BlasGeometry::aabbs`].
    #[must_use]
    pub fn new(min: [f32; 3], max: [f32; 3]) -> Self {
        Self { min, max }
    }
}

/// One geometry of a bottom-level acceleration structure, from data on the
/// host, which [`Blas::new`] copies to the device.
///
/// A geometry holds triangles, from [`BlasGeometry::triangles`], or
/// axis-aligned boxes, from [`BlasGeometry::aabbs`], and all the geometries
/// of one structure hold the same kind. A geometry is opaque by default, so
/// that no any-hit shader runs for it.
///
/// # Examples
///
/// See the example of [`Tlas::new`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlasGeometry<'a> {
    data: GeometryData<'a>,
    indices: Option<&'a [u32]>,
    opaque: bool,
}

/// The primitives of a [`BlasGeometry`].
#[derive(Clone, Copy, Debug, PartialEq)]
enum GeometryData<'a> {
    Triangles(&'a [[f32; 3]]),
    Aabbs(&'a [Aabb]),
}

impl<'a> BlasGeometry<'a> {
    /// Creates a geometry of triangles whose vertices are `vertices`, the x,
    /// y, and z coordinates of each, without indices, so that every three
    /// vertices form a triangle.
    ///
    /// # Examples
    ///
    /// See the example of [`Tlas::new`].
    #[must_use]
    pub fn triangles(vertices: &'a [[f32; 3]]) -> Self {
        Self {
            data: GeometryData::Triangles(vertices),
            indices: None,
            opaque: true,
        }
    }

    /// Creates a geometry of the axis-aligned boxes `boxes`, which an
    /// intersection shader of a ray tracing pipeline tests rays against.
    ///
    /// # Examples
    ///
    /// This example builds a bottom-level structure of one box around the
    /// origin. It needs a GPU driver with ray tracing at run time, so it is
    /// compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Aabb, Blas, BlasGeometry, BlasOptions, Device, DeviceOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let boxes = [Aabb::new([-1.0, -1.0, -1.0], [1.0, 1.0, 1.0])];
    /// let blas = Blas::new(&device, &[BlasGeometry::aabbs(&boxes)], &BlasOptions::default())?;
    /// # drop(blas);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn aabbs(boxes: &'a [Aabb]) -> Self {
        Self {
            data: GeometryData::Aabbs(boxes),
            indices: None,
            opaque: true,
        }
    }

    /// Returns a copy whose triangles take their vertices from `indices`,
    /// so that every three indices name the vertices of a triangle.
    ///
    /// The indices are a multiple of 3 above 0, and each is below the number
    /// of vertices. A geometry of boxes takes no indices.
    ///
    /// # Examples
    ///
    /// See the example of [`Tlas::new`].
    #[must_use]
    pub fn with_indices(self, indices: &'a [u32]) -> Self {
        Self {
            indices: Some(indices),
            ..self
        }
    }

    /// Returns a copy that is opaque when `opaque` is `true`, so that no
    /// any-hit shader runs for it, and that runs the any-hit shader of its
    /// hit group otherwise.
    ///
    /// # Examples
    ///
    /// See the example of [`Tlas::new`].
    #[must_use]
    pub fn with_opaque(self, opaque: bool) -> Self {
        Self { opaque, ..self }
    }
}

/// Whether a build of an acceleration structure favours the speed of the
/// rays that trace it or the speed of the build.
///
/// The enumeration is non-exhaustive, so a later version can add
/// preferences, and a `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`Blas::update`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BuildPreference {
    /// The build takes longer and the rays trace faster, the choice for a
    /// structure that many rays trace.
    #[default]
    FastTrace,
    /// The build is faster and the rays trace slower, the choice for a
    /// structure that a program builds or updates often.
    FastBuild,
}

/// The options of a build of an acceleration structure, which the two kinds
/// of structure share.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct BuildOptions {
    pub(crate) allow_update: bool,
    pub(crate) allow_compaction: bool,
    pub(crate) preference: BuildPreference,
}

/// The options with which [`Blas::new`] builds a bottom-level
/// acceleration structure.
///
/// Start from [`BlasOptions::default`], which allows neither an update nor a
/// compaction and favours the speed of a trace, and change the options that
/// matter with the methods whose names start with `with_`, or through the
/// fields. The struct is non-exhaustive, so a later version can add options,
/// and a program cannot write it as a struct literal.
///
/// # Examples
///
/// See the example of [`Blas::update`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct BlasOptions {
    /// Whether [`Blas::update`] may refit the structure, `false` by default.
    pub allow_update: bool,
    /// Whether [`Blas::compact`] may compact the structure, `false` by
    /// default.
    pub allow_compaction: bool,
    /// Whether the build favours the speed of a trace, the default, or its
    /// own.
    pub preference: BuildPreference,
}

impl BlasOptions {
    /// Returns a copy whose structure [`Blas::update`] may refit when
    /// `allow` is `true`.
    ///
    /// # Examples
    ///
    /// See the example of [`Blas::update`].
    #[must_use]
    pub fn with_allow_update(mut self, allow: bool) -> Self {
        self.allow_update = allow;
        self
    }

    /// Returns a copy whose structure [`Blas::compact`] may compact when
    /// `allow` is `true`.
    ///
    /// # Examples
    ///
    /// See the example of [`Blas::update`].
    #[must_use]
    pub fn with_allow_compaction(mut self, allow: bool) -> Self {
        self.allow_compaction = allow;
        self
    }

    /// Returns a copy with the preference `preference`.
    ///
    /// # Examples
    ///
    /// See the example of [`Blas::update`].
    #[must_use]
    pub fn with_preference(mut self, preference: BuildPreference) -> Self {
        self.preference = preference;
        self
    }
}

/// The options with which [`Tlas::new`] builds a top-level
/// acceleration structure.
///
/// Start from [`TlasOptions::default`], which allows neither an update nor a
/// compaction and favours the speed of a trace, and change the options that
/// matter with the methods whose names start with `with_`, or through the
/// fields. The struct is non-exhaustive, so a later version can add options,
/// and a program cannot write it as a struct literal.
///
/// # Examples
///
/// See the example of [`Tlas::update`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct TlasOptions {
    /// Whether [`Tlas::update`] may refit the structure, `false` by default.
    pub allow_update: bool,
    /// Whether [`Tlas::compact`] may compact the structure, `false` by
    /// default.
    pub allow_compaction: bool,
    /// Whether the build favours the speed of a trace, the default, or its
    /// own.
    pub preference: BuildPreference,
}

impl TlasOptions {
    /// Returns a copy whose structure [`Tlas::update`] may refit when
    /// `allow` is `true`.
    ///
    /// # Examples
    ///
    /// See the example of [`Tlas::update`].
    #[must_use]
    pub fn with_allow_update(mut self, allow: bool) -> Self {
        self.allow_update = allow;
        self
    }

    /// Returns a copy whose structure [`Tlas::compact`] may compact when
    /// `allow` is `true`.
    ///
    /// # Examples
    ///
    /// See the example of [`Tlas::update`].
    #[must_use]
    pub fn with_allow_compaction(mut self, allow: bool) -> Self {
        self.allow_compaction = allow;
        self
    }

    /// Returns a copy with the preference `preference`.
    ///
    /// # Examples
    ///
    /// See the example of [`Tlas::update`].
    #[must_use]
    pub fn with_preference(mut self, preference: BuildPreference) -> Self {
        self.preference = preference;
        self
    }
}

impl From<&BlasOptions> for BuildOptions {
    fn from(options: &BlasOptions) -> Self {
        Self {
            allow_update: options.allow_update,
            allow_compaction: options.allow_compaction,
            preference: options.preference,
        }
    }
}

impl From<&TlasOptions> for BuildOptions {
    fn from(options: &TlasOptions) -> Self {
        Self {
            allow_update: options.allow_update,
            allow_compaction: options.allow_compaction,
            preference: options.preference,
        }
    }
}

bitflags::bitflags! {
    /// The options of one [`Instance`] of a top-level acceleration
    /// structure, which a program combines with `|`, with the values that
    /// Direct3D 12 and Vulkan give them.
    ///
    /// # Examples
    ///
    /// See the example of [`Tlas::new`].
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct InstanceFlags: u32 {
        /// The triangles of the instance are not culled by their facing.
        const TRIANGLE_FACING_CULL_DISABLE = 1;
        /// Counter-clockwise triangles of the instance face the front.
        const TRIANGLE_FRONT_COUNTER_CLOCKWISE = 1 << 1;
        /// Every geometry of the instance counts as opaque. It does not go
        /// together with [`InstanceFlags::NO_OPAQUE`].
        const FORCE_OPAQUE = 1 << 2;
        /// No geometry of the instance counts as opaque.
        const NO_OPAQUE = 1 << 3;
    }
}

/// One instance of a [`Blas`] in a top-level acceleration structure, which
/// places the bottom-level structure in the scene.
///
/// [`Instance::new`] places the structure where it is, with the identifier
/// of its position in the list of [`Tlas::new`], the mask `0xFF`,
/// so that every ray with a mask of `0xFF` sees it, the offset of the hit
/// group 0, and no flags.
///
/// The transform is a matrix of 3 rows and 4 columns, by rows, which maps the
/// coordinates of the bottom-level structure to those of the scene, with the
/// translation in its fourth column. Its first three columns form a matrix
/// that has an inverse, so an instance cannot be flattened to a plane. The
/// identifier and the offset of the hit group are below 2^24, because the
/// record of an instance on the device holds each in 24 bits.
///
/// # Examples
///
/// See the example of [`Tlas::new`].
#[derive(Clone, Copy, Debug)]
pub struct Instance<'a> {
    blas: &'a Blas,
    transform: [[f32; 4]; 3],
    id: Option<u32>,
    mask: u8,
    hit_group_offset: u32,
    flags: InstanceFlags,
}

impl<'a> Instance<'a> {
    /// Creates an instance of `blas` with the defaults of [`Instance`].
    ///
    /// # Examples
    ///
    /// See the example of [`Tlas::new`].
    #[must_use]
    pub fn new(blas: &'a Blas) -> Self {
        Self {
            blas,
            transform: IDENTITY,
            id: None,
            mask: 0xFF,
            hit_group_offset: 0,
            flags: InstanceFlags::empty(),
        }
    }

    /// Returns a copy with the transform `transform`, a matrix of 3 rows and
    /// 4 columns given by rows, whose values are finite and whose first three
    /// columns form a matrix that has an inverse.
    ///
    /// # Examples
    ///
    /// See the example of [`Tlas::new`].
    #[must_use]
    pub fn with_transform(self, transform: [[f32; 4]; 3]) -> Self {
        Self { transform, ..self }
    }

    /// Returns a copy with the identifier `id`, below 2^24, which a shader
    /// reads with `InstanceID()` for a hit on the instance.
    ///
    /// # Examples
    ///
    /// See the example of [`Tlas::new`].
    #[must_use]
    pub fn with_id(self, id: u32) -> Self {
        Self {
            id: Some(id),
            ..self
        }
    }

    /// Returns a copy with the mask `mask`. A ray hits the instance only when
    /// its own mask and `mask` share a bit.
    ///
    /// # Examples
    ///
    /// See the example of [`Tlas::new`].
    #[must_use]
    pub fn with_mask(self, mask: u8) -> Self {
        Self { mask, ..self }
    }

    /// Returns a copy with the offset `offset`, below 2^24, of the hit group
    /// of the instance in the shader table of a ray tracing pipeline.
    ///
    /// # Examples
    ///
    /// See the example of [`Tlas::new`].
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
    /// See the example of [`Tlas::new`].
    #[must_use]
    pub fn with_flags(self, flags: InstanceFlags) -> Self {
        Self { flags, ..self }
    }
}

/// A bottom-level acceleration structure of a [`Device`], which holds the
/// triangles or the axis-aligned boxes of its geometries.
///
/// Build one with [`Blas::new`], and place it in a scene with an
/// [`Instance`] of a [`Tlas`]. The structure keeps the shape and the options
/// of its build: the kind and the counts of its geometries, the indices of
/// each, and whether each is opaque, which an update keeps.
///
/// Cloning a structure is cheap and returns another handle to the same
/// structure, which an update of either refits. A structure keeps its
/// [`Device`] alive.
///
/// A structure is neither [`Send`] nor [`Sync`]: it stays on the thread that
/// created its [`Device`], because the crate keeps all the GPU objects of a
/// device on one thread whatever graphics library runs them. This program
/// does not compile, because a structure is not `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::Blas>();
/// ```
///
/// This program does not compile either, because a structure is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::Blas>();
/// ```
///
/// # Examples
///
/// See the example of [`Tlas::new`].
#[derive(Clone)]
pub struct Blas {
    device: Device,
    inner: backend::Blas,
    /// The shape of the build, which an update keeps, and which only a
    /// structure whose options allow an update holds.
    shape: Option<Rc<[GeometryShape]>>,
    options: BuildOptions,
    updates: Updates,
    thread_bound: PhantomData<*const ()>,
}

/// The number of updates of a [`Blas`], which its clones share.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Updates(Rc<Cell<u64>>);

impl Updates {
    /// Counts one more update.
    pub(crate) fn add(&self) {
        self.0.set(self.0.get().wrapping_add(1));
    }
}

/// The number of updates of each [`Blas`] that the instances of a [`Tlas`]
/// name, as the last build or update of the [`Tlas`] read them, which the
/// clones of the [`Tlas`] share.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReadUpdates(Rc<RefCell<Vec<(Updates, u64)>>>);

impl ReadUpdates {
    /// Records the current number of each of `updates`, in place of the
    /// earlier ones.
    pub(crate) fn read<'a>(&self, updates: impl IntoIterator<Item = &'a Updates>) {
        let read = updates
            .into_iter()
            .map(|updates| (updates.clone(), updates.0.get()))
            .collect();
        *self.0.borrow_mut() = read;
    }

    /// Returns a copy with the same numbers, which a later
    /// [`ReadUpdates::read`] of `self` leaves as it is.
    pub(crate) fn copied(&self) -> Self {
        Self(Rc::new(RefCell::new(self.0.borrow().clone())))
    }

    /// Returns the first position at which `updates` belong to another
    /// [`Blas`] than the recorded ones.
    pub(crate) fn first_other<'a>(
        &self,
        updates: impl IntoIterator<Item = &'a Updates>,
    ) -> Option<usize> {
        self.0
            .borrow()
            .iter()
            .zip(updates)
            .position(|((read, _), updates)| !Rc::ptr_eq(&read.0, &updates.0))
    }

    /// Returns whether a [`Blas`] had an update after its number was read.
    pub(crate) fn is_stale(&self) -> bool {
        self.0
            .borrow()
            .iter()
            .any(|(updates, read)| updates.0.get() != *read)
    }
}

impl Blas {
    /// Builds a bottom-level acceleration structure of `geometries` with the
    /// options `options`.
    ///
    /// The build copies the data of the geometries to the device, builds the
    /// structure, and submits the build, and a later call of the device can
    /// use the structure at once, because every call of the device runs on
    /// one queue after it.
    ///
    /// # Examples
    ///
    /// See the example of [`Tlas::new`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`], before
    /// any work reaches the device, when one of these does not hold, with a
    /// message that names the geometry:
    ///
    /// - The list is not empty, and its geometries are all triangles or all
    ///   boxes.
    /// - Each geometry of triangles has at least one vertex. With indices, its
    ///   index count is above 0 and a multiple of 3, and each index is below
    ///   its vertex count. Without indices, its vertex count is a multiple of
    ///   3.
    /// - Each geometry of boxes has at least one box and no indices, and no
    ///   box has a `min` above its `max` on an axis.
    /// - Each count fits a `u32`.
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::Unsupported`] with the
    /// feature `wgpu`, which has no ray tracing, and with the feature `rhi`
    /// when the device offers no acceleration structures, as
    /// [`RayTracingSupport::acceleration_structures`] reports. Returns an
    /// [`Error`] of kind [`ErrorKind::Backend`] when the backend reports an
    /// error while it builds the structure.
    pub fn new(
        device: &Device,
        geometries: &[BlasGeometry<'_>],
        options: &BlasOptions,
    ) -> Result<Self> {
        let checked = check_geometries(geometries, BUILD_BLAS, None)?;
        let build = BuildOptions::from(options);
        let inner = backend::Blas::build_blas(device.backend(), &checked, build)?;
        Ok(Self {
            device: device.clone(),
            inner,
            shape: options.allow_update.then(|| checked.shape().into()),
            options: build,
            updates: Updates::default(),
            thread_bound: PhantomData,
        })
    }

    /// Refits the structure in place to the moved data of `geometries`,
    /// which have the shape of the build of the structure.
    ///
    /// Every [`Tlas`] whose instances name the structure is stale after the
    /// update, and so is a copy that [`Tlas::compact`] made of it. A dispatch
    /// with a stale [`Tlas`] fails, so call [`Tlas::update`] or build the
    /// [`Tlas`] again first. A copy that [`Blas::compact`] made of the
    /// structure stays as it is.
    ///
    /// The update runs after every earlier dispatch of the device, which the
    /// one queue of the device orders. An update is faster than a build, and a
    /// structure that moves far traces faster when it is built again.
    ///
    /// # Examples
    ///
    /// This example builds a structure of one triangle and a [`Tlas`] of one
    /// instance of it, both of which may be updated. It refits the structure
    /// after its triangle moved by 1 along the x axis, and then the [`Tlas`],
    /// which is stale until then. It needs a GPU driver with ray tracing at
    /// run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{
    ///     Blas, BlasGeometry, BlasOptions, BuildPreference, Device, DeviceOptions, Instance, Tlas,
    ///     TlasOptions,
    /// };
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let options = BlasOptions::default()
    ///     .with_allow_update(true)
    ///     .with_allow_compaction(false)
    ///     .with_preference(BuildPreference::FastBuild);
    /// let triangle = [[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [0.0, 1.0, 1.0]];
    /// let blas = Blas::new(&device, &[BlasGeometry::triangles(&triangle)], &options)?;
    /// let options = TlasOptions::default().with_allow_update(true);
    /// let tlas = Tlas::new(&device, &[Instance::new(&blas)], &options)?;
    ///
    /// let moved = [[1.0, 0.0, 1.0], [2.0, 0.0, 1.0], [1.0, 1.0, 1.0]];
    /// blas.update(&[BlasGeometry::triangles(&moved)])?;
    /// tlas.update(&[Instance::new(&blas)])?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind
    /// [`ErrorKind::InvalidArgument`] when the geometries break a rule of
    /// [`Blas::new`], when the options of the build did not allow
    /// an update, or when the geometries do not have the shape of the build:
    /// the same number and kind of geometries, the same counts, the same
    /// indices, and the same opacity. Returns the errors of
    /// [`Blas::new`] for the device and the backend.
    pub fn update(&self, geometries: &[BlasGeometry<'_>]) -> Result<()> {
        let Some(shape) = &self.shape else {
            return Err(invalid(
                UPDATE,
                "the bottom-level acceleration structure was built without `allow_update`"
                    .to_owned(),
            ));
        };
        let checked = check_geometries(geometries, UPDATE, Some(shape))?;
        if let Some(difference) = shape_difference(shape, &checked) {
            return Err(invalid(UPDATE, difference));
        }
        self.inner.update_blas(self.device.backend(), &checked)?;
        self.updates.add();
        Ok(())
    }

    /// Returns a compacted copy of the structure, which takes less memory
    /// on the device and which rays trace as they trace the structure.
    ///
    /// The copy has the shape and the options of the structure, so it can be
    /// updated when the structure can. An update refits the copy in its
    /// compacted size. The structure stays as it is, so every [`Tlas`] whose
    /// instances name it still names it. A program builds its top-level
    /// structures again from the compacted copies to free the memory of the
    /// originals. The call waits until the device has finished every earlier
    /// submission, to read the compacted size that the device recorded for the
    /// last build or update.
    ///
    /// On Vulkan, that size can be wrong when the last change of the structure
    /// was an [`update`](Self::update), because the device reads the size
    /// without waiting for the update. The copy can then go into a structure
    /// that is too small for it. To avoid this, build the structure again with
    /// [`Blas::new`] and compact the new one.
    ///
    /// On WARP, the software adapter of Windows, rays can miss geometry of the
    /// copy after the copy is updated, without an error, as the section
    /// [Ray tracing](crate#ray-tracing) states.
    ///
    /// # Examples
    ///
    /// This example compacts a structure that was built to allow it. It
    /// needs a GPU driver with ray tracing at run time, so it is compiled but
    /// not run:
    ///
    /// ```no_run
    /// use slango::{Blas, BlasGeometry, BlasOptions, Device, DeviceOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let options = BlasOptions::default().with_allow_compaction(true);
    /// let triangle = [[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [0.0, 1.0, 1.0]];
    /// let blas = Blas::new(&device, &[BlasGeometry::triangles(&triangle)], &options)?;
    /// let compact = blas.compact()?;
    /// # drop(compact);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] when the
    /// options of the build did not allow a compaction, and the errors of
    /// [`Blas::new`] for the device and the backend.
    pub fn compact(&self) -> Result<Self> {
        if !self.options.allow_compaction {
            return Err(invalid(
                COMPACT,
                "the bottom-level acceleration structure was built without `allow_compaction`"
                    .to_owned(),
            ));
        }
        let inner = self.inner.compact(self.device.backend())?;
        Ok(Self {
            device: self.device.clone(),
            inner,
            shape: self.shape.clone(),
            options: self.options,
            updates: Updates::default(),
            thread_bound: PhantomData,
        })
    }

    /// Returns the device of the structure.
    ///
    /// # Examples
    ///
    /// See the example of [`Buffer::device`](crate::Buffer::device).
    #[must_use]
    pub fn device(&self) -> &Device {
        &self.device
    }
}

impl fmt::Debug for Blas {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Blas")
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

/// A top-level acceleration structure of a [`Device`], which holds
/// instances of bottom-level structures.
///
/// The ray queries of a kernel trace it, through
/// [`Call::tlas`](crate::Call::tlas), and so do the rays of a
/// [`RayTracingPipeline`](crate::RayTracingPipeline), through
/// [`Trace::tlas`](crate::Trace::tlas).
///
/// Build one with [`Tlas::new`]. The structure keeps a clone of
/// every [`Blas`] that its instances name, so a bottom-level structure lives
/// while a top-level structure that names it does, and a program may drop
/// its own handles of them.
///
/// The structure holds the bounds that its [`Blas`] values had at its last
/// build or update, so it is stale after a later [`Blas::update`] of one of
/// them. A dispatch with a stale structure fails with an error of kind
/// [`ErrorKind::InvalidArgument`] until [`Tlas::update`] refits it, and a
/// structure that was built without [`TlasOptions::with_allow_update`] has
/// to be built again.
///
/// Cloning a structure is cheap and returns another handle to the same
/// structure, which an update of either refits. A structure keeps its
/// [`Device`] alive.
///
/// A structure is neither [`Send`] nor [`Sync`]: it stays on the thread that
/// created its [`Device`], because the crate keeps all the GPU objects of a
/// device on one thread whatever graphics library runs them. This program
/// does not compile, because a structure is not `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::Tlas>();
/// ```
///
/// This program does not compile either, because a structure is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::Tlas>();
/// ```
///
/// # Examples
///
/// See the example of [`Tlas::new`].
#[derive(Clone)]
pub struct Tlas {
    device: Device,
    inner: backend::Tlas,
    count: usize,
    options: BuildOptions,
    /// The bottom-level structures that the instances of the last build or
    /// update name, which the clones of the structure share.
    bottom_levels: Rc<RefCell<Vec<Blas>>>,
    updates: ReadUpdates,
    thread_bound: PhantomData<*const ()>,
}

impl Tlas {
    /// Builds a top-level acceleration structure of `instances` with the
    /// options `options`.
    ///
    /// The build writes the record of each instance to the device, builds the
    /// structure, and submits the build, and a later call of the device can
    /// use the structure at once. The structure keeps a clone of every
    /// [`Blas`] that `instances` name.
    ///
    /// # Examples
    ///
    /// This example builds a bottom-level structure of one triangle, given by
    /// three indices, a top-level structure of two instances of it, and runs
    /// a kernel that traces one ray query against the scene and writes the
    /// distance of the hit. It needs a GPU driver with ray tracing at run
    /// time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{
    ///     Blas, BlasGeometry, BlasOptions, Buffer, Device, DeviceOptions, Instance, InstanceFlags,
    ///     Tlas, TlasOptions,
    /// };
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let support = device.ray_tracing_support();
    /// assert!(support.acceleration_structures() && support.ray_queries());
    /// println!("ray tracing pipelines: {}", support.pipelines());
    ///
    /// let vertices = [[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [0.0, 1.0, 1.0]];
    /// let geometry = BlasGeometry::triangles(&vertices)
    ///     .with_indices(&[0, 1, 2])
    ///     .with_opaque(true);
    /// let blas = Blas::new(&device, &[geometry], &BlasOptions::default())?;
    /// let far = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 4.0]];
    /// let tlas = Tlas::new(
    ///     &device,
    ///     &[
    ///         Instance::new(&blas).with_id(1),
    ///         Instance::new(&blas)
    ///             .with_transform(far)
    ///             .with_id(2)
    ///             .with_mask(0x01)
    ///             .with_hit_group_offset(0)
    ///             .with_flags(InstanceFlags::FORCE_OPAQUE),
    ///     ],
    ///     &TlasOptions::default(),
    /// )?;
    ///
    /// let module = device.load_module_from_source(
    ///     "query",
    ///     r#"
    ///         RaytracingAccelerationStructure scene;
    ///         RWStructuredBuffer<float> hits;
    ///
    ///         [shader("compute")]
    ///         [numthreads(1, 1, 1)]
    ///         void query()
    ///         {
    ///             RayDesc ray = { float3(0.25, 0.25, 0.0), 0.0, float3(0.0, 0.0, 1.0), 100.0 };
    ///             RayQuery<RAY_FLAG_NONE> q;
    ///             q.TraceRayInline(scene, RAY_FLAG_NONE, 0xFF, ray);
    ///             q.Proceed();
    ///             hits[0] = q.CommittedStatus() == COMMITTED_TRIANGLE_HIT ? q.CommittedRayT() : -1.0;
    ///         }
    ///     "#,
    /// )?;
    /// let hits = Buffer::<f32>::zeroed(&device, 1)?;
    /// module.kernel("query")?.call().tlas("scene", &tlas).bind("hits", &hits).dispatch([1, 1, 1])?;
    /// assert_eq!(hits.read()?, [1.0]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`], before any
    /// work reaches the device, when the list is empty or holds more than
    /// `u32::MAX` instances, or when an instance names a [`Blas`] of another
    /// device, has an identifier or an offset of the hit group of 2^24 or
    /// more, a transform with a value that is not finite or whose first three
    /// columns have the determinant 0 in double precision, or flags with a bit
    /// that [`InstanceFlags`] does not define or with both
    /// [`InstanceFlags::FORCE_OPAQUE`] and [`InstanceFlags::NO_OPAQUE`], with
    /// a message that names the instance. Returns the errors of
    /// [`Blas::new`] for the device and the backend.
    pub fn new(device: &Device, instances: &[Instance<'_>], options: &TlasOptions) -> Result<Self> {
        let checked = check_instances(device, instances, BUILD_TLAS)?;
        let build = BuildOptions::from(options);
        let inner = backend::Tlas::build_tlas(device.backend(), &checked, build)?;
        let bottom_levels = instances
            .iter()
            .map(|instance| instance.blas.clone())
            .collect();
        let updates = ReadUpdates::default();
        updates.read(updates_of(instances));
        Ok(Self {
            device: device.clone(),
            inner,
            count: instances.len(),
            options: build,
            bottom_levels: Rc::new(RefCell::new(bottom_levels)),
            updates,
            thread_bound: PhantomData,
        })
    }

    /// Refits the structure in place to `instances`, as many as its build
    /// had, such as with moved transforms or other bottom-level structures.
    ///
    /// On a device of the type `DeviceType::Cuda`, each instance names the
    /// same [`Blas`], or a clone of it, as the instance at its position in the
    /// last build or update, because OptiX cannot change it in an update. A
    /// copy that [`Blas::compact`] returns is another [`Blas`]. Build the
    /// structure again with [`Tlas::new`] to name another one there.
    ///
    /// The structure then keeps clones of the [`Blas`] values of
    /// `instances` in place of those of its build. An update runs after
    /// every earlier dispatch of the device, which the one queue of the
    /// device orders.
    ///
    /// # Examples
    ///
    /// This example builds a structure of one instance that may be updated,
    /// and moves the instance by 2 along the x axis. It needs a GPU driver
    /// with ray tracing at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{
    ///     Blas, BlasGeometry, BlasOptions, BuildPreference, Device, DeviceOptions, Instance, Tlas,
    ///     TlasOptions,
    /// };
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let triangle = [[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [0.0, 1.0, 1.0]];
    /// let blas = Blas::new(&device, &[BlasGeometry::triangles(&triangle)], &BlasOptions::default())?;
    /// let options = TlasOptions::default()
    ///     .with_allow_update(true)
    ///     .with_allow_compaction(false)
    ///     .with_preference(BuildPreference::FastBuild);
    /// let tlas = Tlas::new(&device, &[Instance::new(&blas)], &options)?;
    /// let moved = [[1.0, 0.0, 0.0, 2.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];
    /// tlas.update(&[Instance::new(&blas).with_transform(moved)])?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] when the
    /// instances break a rule of [`Tlas::new`], when the options of
    /// the build did not allow an update, or when the number of instances
    /// differs from that of the build. Returns an [`Error`] of kind
    /// [`ErrorKind::Unsupported`] on a device of the type `DeviceType::Cuda`
    /// when an instance names another [`Blas`] than before. Returns the errors
    /// of [`Tlas::new`] for the device and the backend.
    pub fn update(&self, instances: &[Instance<'_>]) -> Result<()> {
        if !self.options.allow_update {
            return Err(invalid(
                UPDATE,
                "the top-level acceleration structure was built without `allow_update`".to_owned(),
            ));
        }
        let checked = check_instances(&self.device, instances, UPDATE)?;
        if instances.len() != self.count {
            return Err(invalid(
                UPDATE,
                format!(
                    "the update has {} instances, and the build of the top-level acceleration structure had {}",
                    instances.len(),
                    self.count
                ),
            ));
        }
        let other = self.updates.first_other(updates_of(instances));
        self.inner
            .update_tlas(self.device.backend(), &checked, other)?;
        let bottom_levels = instances
            .iter()
            .map(|instance| instance.blas.clone())
            .collect();
        *self.bottom_levels.borrow_mut() = bottom_levels;
        self.updates.read(updates_of(instances));
        Ok(())
    }

    /// Returns a compacted copy of the structure, which takes less memory
    /// on the device and which rays trace as they trace the structure.
    ///
    /// The copy has the options of the structure and clones of the same
    /// [`Blas`] values, so it can be updated when the structure can. The
    /// structure stays as it is. A copy of a stale structure is stale, and a
    /// later update of the structure leaves the copy as it is. The call waits
    /// until the device has finished every earlier submission, to read the
    /// compacted size that the device recorded for the last build or update.
    ///
    /// On Vulkan, that size can be wrong when the last change of the structure
    /// was an [`update`](Self::update), because the device reads the size
    /// without waiting for the update. The copy can then go into a structure
    /// that is too small for it. To avoid this, build the structure again with
    /// [`Tlas::new`] and compact the new one.
    ///
    /// On WARP, the software adapter of Windows, rays can miss geometry of the
    /// copy after the copy is updated, without an error, as the section
    /// [Ray tracing](crate#ray-tracing) states.
    ///
    /// # Examples
    ///
    /// See the example of [`Blas::compact`], which compacts a bottom-level
    /// structure in the same way.
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::InvalidArgument`] when the
    /// options of the build did not allow a compaction, and the errors of
    /// [`Tlas::new`] for the device and the backend.
    pub fn compact(&self) -> Result<Self> {
        if !self.options.allow_compaction {
            return Err(invalid(
                COMPACT,
                "the top-level acceleration structure was built without `allow_compaction`"
                    .to_owned(),
            ));
        }
        let inner = self.inner.compact(self.device.backend())?;
        let bottom_levels = self.bottom_levels.borrow().clone();
        Ok(Self {
            device: self.device.clone(),
            inner,
            count: self.count,
            options: self.options,
            bottom_levels: Rc::new(RefCell::new(bottom_levels)),
            updates: self.updates.copied(),
            thread_bound: PhantomData,
        })
    }

    /// Returns the updates of the [`Blas`] values that the structure has
    /// read.
    pub(crate) fn updates(&self) -> &ReadUpdates {
        &self.updates
    }

    /// Returns whether the structure was built on `device` or a clone of it.
    pub(crate) fn is_on(&self, device: &Device) -> bool {
        self.device == *device
    }

    pub(crate) fn backend(&self) -> &backend::Tlas {
        &self.inner
    }

    /// Returns the device of the structure.
    ///
    /// # Examples
    ///
    /// See the example of [`Buffer::device`](crate::Buffer::device).
    #[must_use]
    pub fn device(&self) -> &Device {
        &self.device
    }
}

impl fmt::Debug for Tlas {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tlas")
            .field("instances", &self.count)
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl Device {
    /// Returns what the device offers of ray tracing.
    ///
    /// # Examples
    ///
    /// See the example of [`Tlas::new`].
    #[must_use]
    pub fn ray_tracing_support(&self) -> RayTracingSupport {
        self.backend().ray_tracing_support()
    }
}

/// Returns the updates of the [`Blas`] of each of `instances`.
fn updates_of<'a>(instances: &'a [Instance<'a>]) -> impl Iterator<Item = &'a Updates> {
    instances.iter().map(|instance| &instance.blas.updates)
}

/// The checked geometries of one build or update, all of one kind, which
/// the backend copies to the device.
#[derive(Debug, PartialEq)]
pub(crate) enum Geometries<'a> {
    Triangles(Vec<Triangles<'a>>),
    Aabbs(Vec<Aabbs<'a>>),
}

/// One checked geometry of triangles, with its counts.
#[derive(Debug, PartialEq)]
pub(crate) struct Triangles<'a> {
    pub(crate) vertices: &'a [[f32; 3]],
    pub(crate) vertex_count: u32,
    pub(crate) indices: Option<(&'a [u32], u32)>,
    pub(crate) opaque: bool,
}

/// One checked geometry of boxes, with its count.
#[derive(Debug, PartialEq)]
pub(crate) struct Aabbs<'a> {
    pub(crate) boxes: &'a [Aabb],
    pub(crate) count: u32,
    pub(crate) opaque: bool,
}

/// The shape of one geometry, which an update keeps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GeometryShape {
    Triangles {
        vertex_count: u32,
        indices: Option<Box<[u32]>>,
        opaque: bool,
    },
    Aabbs {
        count: u32,
        opaque: bool,
    },
}

impl Geometries<'_> {
    /// Returns the shape of each geometry, in the order of the geometries.
    pub(crate) fn shape(&self) -> Vec<GeometryShape> {
        match self {
            Self::Triangles(triangles) => triangles
                .iter()
                .map(|geometry| GeometryShape::Triangles {
                    vertex_count: geometry.vertex_count,
                    indices: geometry.indices.map(|(indices, _)| indices.into()),
                    opaque: geometry.opaque,
                })
                .collect(),
            Self::Aabbs(boxes) => boxes
                .iter()
                .map(|geometry| GeometryShape::Aabbs {
                    count: geometry.count,
                    opaque: geometry.opaque,
                })
                .collect(),
        }
    }
}

fn invalid(operation: &'static str, detail: String) -> Error {
    Error::new(ErrorKind::InvalidArgument, operation).with_detail(detail)
}

/// Returns `count` as a `u32`, or fails, with `what` as the noun of the
/// count, such as "vertices".
fn count(count: usize, what: &str, of: &str, operation: &'static str) -> Result<u32> {
    u32::try_from(count).ok().ok_or_else(|| {
        invalid(
            operation,
            format!(
                "{of} has {count} {what}, more than the {} that a count of a build holds",
                u32::MAX
            ),
        )
    })
}

/// Checks the geometries of a build or an update of a bottom-level
/// structure and returns them with their counts.
///
/// For an update, `built` is the shape of the build, and the pass over the
/// indices of each geometry of triangles also compares them with those of
/// the build, and fails when they differ.
pub(crate) fn check_geometries<'a>(
    geometries: &[BlasGeometry<'a>],
    operation: &'static str,
    built: Option<&[GeometryShape]>,
) -> Result<Geometries<'a>> {
    let Some(first) = geometries.first() else {
        return Err(invalid(
            operation,
            "the bottom-level acceleration structure has no geometry".to_owned(),
        ));
    };
    let mut checked = match first.data {
        GeometryData::Triangles(_) => Geometries::Triangles(Vec::new()),
        GeometryData::Aabbs(_) => Geometries::Aabbs(Vec::new()),
    };
    for (index, geometry) in geometries.iter().enumerate() {
        let of = format!("the geometry {index} of the bottom-level acceleration structure");
        match (&mut checked, geometry.data) {
            (Geometries::Triangles(list), GeometryData::Triangles(vertices)) => {
                let built = built.and_then(|shape| shape.get(index));
                let triangles = check_triangles(vertices, geometry, &of, operation, built)
                    .map_err(|failure| match failure {
                        Failure::Invalid(error) => error,
                        Failure::OtherIndices => invalid(operation, differs(index, "its indices")),
                    })?;
                list.push(triangles);
            }
            (Geometries::Aabbs(list), GeometryData::Aabbs(boxes)) => {
                list.push(check_aabbs(boxes, geometry, &of, operation)?);
            }
            (Geometries::Triangles(_), GeometryData::Aabbs(_)) => {
                return Err(mixed(&of, "boxes", "triangles", operation));
            }
            (Geometries::Aabbs(_), GeometryData::Triangles(_)) => {
                return Err(mixed(&of, "triangles", "boxes", operation));
            }
        }
    }
    Ok(checked)
}

fn mixed(of: &str, kind: &str, first: &str, operation: &'static str) -> Error {
    invalid(
        operation,
        format!(
            "{of} holds {kind}, and the geometry 0 holds {first}, and the geometries of one structure hold one kind"
        ),
    )
}

/// Why the check of a geometry of triangles failed.
enum Failure {
    /// The geometry breaks a rule of a build.
    Invalid(Error),
    /// The geometry has indices other than those of the build that it
    /// updates.
    OtherIndices,
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Invalid(error)
    }
}

/// Checks one geometry of triangles, and for an update, whose geometry of
/// the build has the shape `built`, compares its indices with those of the
/// build in the same pass that checks each index against the vertex count.
fn check_triangles<'a>(
    vertices: &'a [[f32; 3]],
    geometry: &BlasGeometry<'a>,
    of: &str,
    operation: &'static str,
    built: Option<&GeometryShape>,
) -> std::result::Result<Triangles<'a>, Failure> {
    let vertex_count = count(vertices.len(), "vertices", of, operation)?;
    if vertex_count == 0 {
        return Err(invalid(operation, format!("{of} has no vertex")).into());
    }
    let indices = match geometry.indices {
        Some(indices) => {
            let index_count = count(indices.len(), "indices", of, operation)?;
            if index_count == 0 || index_count % 3 != 0 {
                return Err(invalid(
                    operation,
                    format!(
                        "{of} has {index_count} indices, and an index count is a multiple of 3 above 0"
                    ),
                )
                .into());
            }
            let expected = match built {
                Some(GeometryShape::Triangles {
                    vertex_count: built_count,
                    indices: Some(built_indices),
                    ..
                }) if *built_count == vertex_count => Some(&**built_indices),
                _ => None,
            };
            let mut same = expected.is_some_and(|expected| expected.len() == indices.len());
            for (position, &index) in indices.iter().enumerate() {
                if index >= vertex_count {
                    return Err(invalid(
                        operation,
                        format!(
                            "{of} has the index {index} at the position {position}, past its {vertex_count} vertices"
                        ),
                    )
                    .into());
                }
                same = same && expected.and_then(|expected| expected.get(position)) == Some(&index);
            }
            if expected.is_some() && !same {
                return Err(Failure::OtherIndices);
            }
            Some((indices, index_count))
        }
        None if vertex_count % 3 != 0 => {
            return Err(invalid(
                operation,
                format!(
                    "{of} has {vertex_count} vertices and no indices, and without indices a vertex count is a multiple of 3"
                ),
            )
            .into());
        }
        None => None,
    };
    Ok(Triangles {
        vertices,
        vertex_count,
        indices,
        opaque: geometry.opaque,
    })
}

fn check_aabbs<'a>(
    boxes: &'a [Aabb],
    geometry: &BlasGeometry<'a>,
    of: &str,
    operation: &'static str,
) -> Result<Aabbs<'a>> {
    if geometry.indices.is_some() {
        return Err(invalid(
            operation,
            format!("{of} holds boxes and has indices, which only triangles take"),
        ));
    }
    let count = count(boxes.len(), "boxes", of, operation)?;
    if count == 0 {
        return Err(invalid(operation, format!("{of} has no box")));
    }
    for (position, aabb) in boxes.iter().enumerate() {
        let axes = ["x", "y", "z"]
            .into_iter()
            .zip(aabb.min.iter().zip(&aabb.max));
        for (axis, (min, max)) in axes {
            if min > max {
                return Err(invalid(
                    operation,
                    format!(
                        "the box {position} of {of} has the minimum {min} above the maximum {max} on the {axis} axis"
                    ),
                ));
            }
        }
    }
    Ok(Aabbs {
        boxes,
        count,
        opaque: geometry.opaque,
    })
}

/// Returns the message of a geometry of an update at `index` that differs in
/// `what` from the geometry of the build.
fn differs(index: usize, what: &str) -> String {
    format!(
        "the geometry {index} of the update differs in {what} from that of the build of the bottom-level acceleration structure, and an update keeps the shape of the build"
    )
}

/// Returns how the checked geometries `of_update` of an update differ from
/// the shape `of_build` of the build, apart from the contents of their
/// indices, which [`check_geometries`] compares, or `None` when they do not.
pub(crate) fn shape_difference(
    of_build: &[GeometryShape],
    of_update: &Geometries<'_>,
) -> Option<String> {
    let updated: Vec<(u32, Option<bool>, bool)> = match of_update {
        Geometries::Triangles(list) => list
            .iter()
            .map(|geometry| {
                (
                    geometry.vertex_count,
                    Some(geometry.indices.is_some()),
                    geometry.opaque,
                )
            })
            .collect(),
        Geometries::Aabbs(list) => list
            .iter()
            .map(|geometry| (geometry.count, None, geometry.opaque))
            .collect(),
    };
    if of_build.len() != updated.len() {
        return Some(format!(
            "the update has {} geometries, and the build of the bottom-level acceleration structure had {}",
            updated.len(),
            of_build.len()
        ));
    }
    of_build.iter().zip(updated).enumerate().find_map(
        |(index, (built, (count, has_indices, opaque)))| {
            let what = match (built, has_indices) {
                (GeometryShape::Triangles { .. }, None)
                | (GeometryShape::Aabbs { .. }, Some(_)) => "its kind",
                (
                    GeometryShape::Triangles {
                        vertex_count,
                        indices,
                        opaque: built_opaque,
                    },
                    Some(has_indices),
                ) => {
                    if *vertex_count != count {
                        "its vertex count"
                    } else if indices.is_some() != has_indices {
                        "its indices"
                    } else if *built_opaque != opaque {
                        "its opacity"
                    } else {
                        return None;
                    }
                }
                (
                    GeometryShape::Aabbs {
                        count: built_count,
                        opaque: built_opaque,
                    },
                    None,
                ) => {
                    if *built_count != count {
                        "its count of boxes"
                    } else if *built_opaque != opaque {
                        "its opacity"
                    } else {
                        return None;
                    }
                }
            };
            Some(differs(index, what))
        },
    )
}

/// Checks the instances of a build or an update of a top-level structure on
/// `device` and returns the record of each that the backend writes, with the
/// identifier that its position gives it when it has none of its own.
pub(crate) fn check_instances<'a>(
    device: &Device,
    instances: &[Instance<'a>],
    operation: &'static str,
) -> Result<Vec<backend::InstanceRecord<'a>>> {
    let of = "the top-level acceleration structure";
    if count(instances.len(), "instances", of, operation)? == 0 {
        return Err(invalid(operation, format!("{of} has no instance")));
    }
    let mut checked = Vec::with_capacity(instances.len());
    for (position, instance) in (0_u32..).zip(instances) {
        if instance.blas.device != *device {
            return Err(invalid(
                operation,
                format!(
                    "the instance {position} of {of} names a bottom-level acceleration structure of another device"
                ),
            ));
        }
        let id = check_instance(
            position,
            instance.id,
            instance.hit_group_offset,
            &instance.transform,
            instance.flags,
        )
        .map_err(|detail| {
            invalid(
                operation,
                format!("the instance {position} of {of} {detail}"),
            )
        })?;
        checked.push(backend::instance_record(
            &instance.blas.inner,
            instance.transform,
            id,
            instance.mask,
            instance.hit_group_offset,
            instance.flags,
        ));
    }
    Ok(checked)
}

/// Checks the fields of the instance at `position` that the record of an
/// instance holds, and returns its identifier, which is `id` or, without
/// one, its position, or what is wrong with the fields otherwise.
pub(crate) fn check_instance(
    position: u32,
    id: Option<u32>,
    hit_group_offset: u32,
    transform: &[[f32; 4]; 3],
    flags: InstanceFlags,
) -> std::result::Result<u32, String> {
    let (id, source) = match id {
        Some(id) => (id, "that it was given"),
        None => (position, "of its position"),
    };
    if id >= INSTANCE_FIELD_LIMIT {
        return Err(format!(
            "has the identifier {id} {source}, and an identifier is below 2^24"
        ));
    }
    if hit_group_offset >= INSTANCE_FIELD_LIMIT {
        return Err(format!(
            "has the offset {hit_group_offset} of its hit group, and an offset is below 2^24"
        ));
    }
    if let Some(value) = transform.iter().flatten().find(|value| !value.is_finite()) {
        return Err(format!(
            "has the value {value} in its transform, which is not finite"
        ));
    }
    if determinant(transform) == 0.0 {
        return Err(
            "has a transform without an inverse, whose first three columns have the determinant 0"
                .to_owned(),
        );
    }
    if InstanceFlags::from_bits(flags.bits()).is_none() {
        return Err(format!(
            "has the flags {:#x}, with a bit that no instance flag defines",
            flags.bits()
        ));
    }
    if flags.contains(InstanceFlags::FORCE_OPAQUE | InstanceFlags::NO_OPAQUE) {
        return Err(
            "has both of the flags FORCE_OPAQUE and NO_OPAQUE, which exclude each other".to_owned(),
        );
    }
    Ok(id)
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

#[cfg(test)]
mod tests;
