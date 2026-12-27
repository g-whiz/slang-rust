use super::{BlasGeometry, GeometryData, GeometryShape};

/// How the indices of a geometry of linear swept spheres give its segments.
///
/// The enumeration is non-exhaustive, so a later version can add modes, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`BlasGeometry::linear_swept_spheres`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LinearSweptSpheresIndexing {
    /// Every two indices name the two vertices of a segment, so the count of
    /// indices is even. A CUDA device does not take this mode.
    List,
    /// Each index `k` gives the segment from the vertex `k` to the vertex
    /// `k + 1`. Every device with linear swept spheres takes this mode.
    Successive,
}

/// Which ends of the segments of a geometry of linear swept spheres are
/// closed with a sphere.
///
/// The enumeration is non-exhaustive, so a later version can add end caps,
/// and a `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`BlasGeometry::linear_swept_spheres`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LinearSweptSpheresEndCaps {
    /// No segment has an end cap, so that a ray can enter a segment through
    /// its open end. A CUDA device does not take this setting.
    None,
    /// Segments that follow each other form a chain without a gap, and the
    /// ends of the chain are closed. Every device with linear swept spheres
    /// takes this setting.
    #[default]
    Chained,
}

/// The centres and the radii of the spheres of a geometry, or of the vertices
/// of its segments.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SphereData<'a> {
    pub(crate) centres: &'a [[f32; 3]],
    pub(crate) radii: &'a [f32],
}

/// The segments of a geometry of linear swept spheres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SegmentData<'a> {
    pub(crate) vertices: SphereData<'a>,
    pub(crate) indices: &'a [u32],
    pub(crate) indexing: LinearSweptSpheresIndexing,
}

/// One geometry of spheres, whose data the build checks.
#[derive(Debug, PartialEq)]
pub(crate) struct Spheres<'a> {
    pub(crate) data: SphereData<'a>,
    pub(crate) opaque: bool,
}

/// One geometry of linear swept spheres, whose data the build checks.
#[derive(Debug, PartialEq)]
pub(crate) struct LinearSweptSpheres<'a> {
    pub(crate) data: SegmentData<'a>,
    pub(crate) end_caps: LinearSweptSpheresEndCaps,
    pub(crate) opaque: bool,
}

impl<'a> BlasGeometry<'a> {
    /// Creates a geometry of spheres, one around each of `centres`, the x, y,
    /// and z coordinates of each, with the radius at the same position of
    /// `radii`.
    ///
    /// The two slices have the same length, and each radius is at least 0.
    /// The geometry takes no indices.
    ///
    /// The device has to offer [`RayTracingSupport::spheres`]. A ray tracing
    /// pipeline that traces the geometry has the flag
    /// [`RayTracingPipelineFlags::SPHERES`], and its hit group for the
    /// geometry has the intersection [`BuiltInIntersection::Spheres`]. In a
    /// closest-hit or any-hit entry point, `IsSphereHit()` tells whether the
    /// ray hit a sphere, and `GetSpherePositionAndRadius()` returns its centre
    /// and radius.
    ///
    /// On a CUDA device, a structure of spheres may not be traced correctly.
    /// The section [Ray tracing](crate#ray-tracing) describes this limit and
    /// those of spheres on Vulkan.
    ///
    /// # Examples
    ///
    /// This example builds a structure of two spheres on a device that offers
    /// them. It needs a GPU driver with ray tracing at run time, so it is
    /// compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Blas, BlasGeometry, BlasOptions, Device, DeviceOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// if device.ray_tracing_support().spheres() {
    ///     let centres = [[0.0, 0.0, 3.0], [4.0, 0.0, 5.0]];
    ///     let geometry = BlasGeometry::spheres(&centres, &[1.0, 2.0]);
    ///     let blas = Blas::new(&device, &[geometry], &BlasOptions::default())?;
    /// #   drop(blas);
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// [`BuiltInIntersection::Spheres`]: crate::BuiltInIntersection::Spheres
    /// [`RayTracingPipelineFlags::SPHERES`]: crate::RayTracingPipelineFlags::SPHERES
    /// [`RayTracingSupport::spheres`]: crate::RayTracingSupport::spheres
    #[must_use]
    pub fn spheres(centres: &'a [[f32; 3]], radii: &'a [f32]) -> Self {
        Self::of(GeometryData::Spheres(SphereData { centres, radii }))
    }

    /// Creates a geometry of linear swept spheres, the segments that a sphere
    /// sweeps as it moves from one vertex to another while its radius changes
    /// linearly, such as the pieces of a hair or of a curve.
    ///
    /// Each of `vertices` holds the x, y, and z coordinates of a vertex, and
    /// `radii` the radius of the sphere at the vertex of the same position.
    /// The two slices have the same length, and each radius is at least 0.
    /// `indices` give the segments as `indexing` states, and the position of a
    /// segment is the index of its primitive.
    ///
    /// The ends of the segments are [`LinearSweptSpheresEndCaps::Chained`]
    /// unless [`BlasGeometry::with_end_caps`] changes them. A CUDA device takes
    /// only [`LinearSweptSpheresIndexing::Successive`] and these end caps, so a
    /// geometry with both builds on every device that offers
    /// [`RayTracingSupport::linear_swept_spheres`].
    ///
    /// A ray tracing pipeline that traces the geometry has the flag
    /// [`RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES`], and its hit group for
    /// the geometry has the intersection
    /// [`BuiltInIntersection::LinearSweptSpheres`]. In a closest-hit or any-hit
    /// entry point, `IsLssHit()` tells whether the ray hit a segment, and
    /// `GetLssPositionsAndRadii()` returns its two vertices and their radii.
    ///
    /// On a CUDA device, every ray misses a structure of linear swept spheres
    /// that was built with [`BuildPreference::FastBuild`], so build it with
    /// [`BuildPreference::FastTrace`], the default. With other options, the
    /// structure may not be traced correctly there either. The section
    /// [Ray tracing](crate#ray-tracing) describes these limits and those of
    /// linear swept spheres on Vulkan.
    ///
    /// # Examples
    ///
    /// This example builds a structure of a strand of two segments through
    /// three vertices, which becomes thinner towards its end, on a device that
    /// offers linear swept spheres. It needs a GPU driver with ray tracing at
    /// run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{
    ///     Blas, BlasGeometry, BlasOptions, Device, DeviceOptions, LinearSweptSpheresEndCaps,
    ///     LinearSweptSpheresIndexing,
    /// };
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// if device.ray_tracing_support().linear_swept_spheres() {
    ///     let vertices = [[0.0, 0.0, 3.0], [1.0, 0.0, 3.0], [2.0, 1.0, 3.0]];
    ///     let geometry = BlasGeometry::linear_swept_spheres(
    ///         &vertices,
    ///         &[0.2, 0.1, 0.0],
    ///         &[0, 1],
    ///         LinearSweptSpheresIndexing::Successive,
    ///     )
    ///     .with_end_caps(LinearSweptSpheresEndCaps::Chained);
    ///     let blas = Blas::new(&device, &[geometry], &BlasOptions::default())?;
    /// #   drop(blas);
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// [`BuildPreference::FastBuild`]: crate::BuildPreference::FastBuild
    /// [`BuildPreference::FastTrace`]: crate::BuildPreference::FastTrace
    /// [`BuiltInIntersection::LinearSweptSpheres`]: crate::BuiltInIntersection::LinearSweptSpheres
    /// [`RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES`]: crate::RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES
    /// [`RayTracingSupport::linear_swept_spheres`]: crate::RayTracingSupport::linear_swept_spheres
    #[must_use]
    pub fn linear_swept_spheres(
        vertices: &'a [[f32; 3]],
        radii: &'a [f32],
        indices: &'a [u32],
        indexing: LinearSweptSpheresIndexing,
    ) -> Self {
        Self::of(GeometryData::LinearSweptSpheres(SegmentData {
            vertices: SphereData {
                centres: vertices,
                radii,
            },
            indices,
            indexing,
        }))
    }

    /// Returns a copy whose segments have the end caps `end_caps`, which only
    /// a geometry of linear swept spheres takes.
    ///
    /// # Examples
    ///
    /// See the example of [`BlasGeometry::linear_swept_spheres`].
    #[must_use]
    pub fn with_end_caps(self, end_caps: LinearSweptSpheresEndCaps) -> Self {
        Self {
            end_caps: Some(end_caps),
            ..self
        }
    }
}

impl Spheres<'_> {
    pub(super) fn shape(&self) -> GeometryShape {
        GeometryShape::Spheres {
            count: self.data.centres.len(),
            opaque: self.opaque,
        }
    }

    /// Returns what of the geometry of an update differs from the shape
    /// `built` of the geometry of the build.
    pub(super) fn difference(&self, built: &GeometryShape) -> Option<&'static str> {
        let GeometryShape::Spheres { count, opaque } = built else {
            return Some("its kind");
        };
        if *count != self.data.centres.len() {
            Some("its count of spheres")
        } else if *opaque != self.opaque {
            Some("its opacity")
        } else {
            None
        }
    }
}

impl LinearSweptSpheres<'_> {
    pub(super) fn shape(&self) -> GeometryShape {
        GeometryShape::LinearSweptSpheres {
            vertex_count: self.data.vertices.centres.len(),
            indices: self.data.indices.into(),
            indexing: self.data.indexing,
            end_caps: self.end_caps,
            opaque: self.opaque,
        }
    }

    /// Returns what of the geometry of an update differs from the shape
    /// `built` of the geometry of the build.
    pub(super) fn difference(&self, built: &GeometryShape) -> Option<&'static str> {
        let GeometryShape::LinearSweptSpheres {
            vertex_count,
            indices,
            indexing,
            end_caps,
            opaque,
        } = built
        else {
            return Some("its kind");
        };
        if *vertex_count != self.data.vertices.centres.len() {
            Some("its vertex count")
        } else if **indices != *self.data.indices {
            Some("its indices")
        } else if *indexing != self.data.indexing {
            Some("its indexing mode")
        } else if *end_caps != self.end_caps {
            Some("its end caps")
        } else if *opaque != self.opaque {
            Some("its opacity")
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests;
