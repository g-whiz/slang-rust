use std::cell::Cell;
use std::rc::Rc;

use super::{Geometries, Instance, InstanceFlags, RayTracingSupport};
use crate::ray_tracing::RayTracingPipelineFlags;

/// The flags of a ray tracing pipeline that can trace a
/// [`Tlas`](super::Tlas), which its clones share, and which each build and
/// update of it sets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Needs(Rc<Cell<RayTracingPipelineFlags>>);

impl Needs {
    pub(crate) fn get(&self) -> RayTracingPipelineFlags {
        self.0.get()
    }

    /// Takes the flags that the bottom-level structures of `instances` need,
    /// in place of the earlier ones.
    pub(super) fn read(&self, instances: &[Instance<'_>]) {
        self.set(
            instances
                .iter()
                .map(|instance| instance.blas.needs)
                .collect(),
        );
    }

    pub(crate) fn set(&self, flags: RayTracingPipelineFlags) {
        self.0.set(flags);
    }

    /// Returns a copy with the same flags, which a later [`Needs::set`] of
    /// `self` leaves as it is.
    pub(super) fn copied(&self) -> Self {
        Self(Rc::new(Cell::new(self.get())))
    }
}

impl Geometries<'_> {
    /// Returns the flags of a ray tracing pipeline that can trace the
    /// geometries, each of which stands for a feature that a build of them
    /// needs of its device.
    pub(super) fn needs(&self) -> RayTracingPipelineFlags {
        match self {
            Self::Triangles(list) if list.iter().any(|geometry| geometry.micromap.is_some()) => {
                RayTracingPipelineFlags::OPACITY_MICROMAPS
            }
            Self::Triangles(_) | Self::Aabbs(_) => RayTracingPipelineFlags::empty(),
            Self::Spheres(_) => RayTracingPipelineFlags::SPHERES,
            Self::LinearSweptSpheres(_) => RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES,
        }
    }
}

/// Returns the flag of a pipeline that stands for the feature that the flags
/// of `instances` need of their device.
pub(super) fn needs_of_flags(instances: &[Instance<'_>]) -> RayTracingPipelineFlags {
    let forced = instances.iter().any(|instance| {
        instance
            .flags
            .contains(InstanceFlags::FORCE_OPACITY_MICROMAP_2_STATE)
    });
    if forced {
        RayTracingPipelineFlags::OPACITY_MICROMAPS
    } else {
        RayTracingPipelineFlags::empty()
    }
}

impl RayTracingSupport {
    /// Returns whether the device builds and traces the geometry of
    /// [`BlasGeometry::spheres`](crate::BlasGeometry::spheres).
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`BlasGeometry::spheres`](crate::BlasGeometry::spheres).
    #[must_use]
    pub fn spheres(self) -> bool {
        self.geometries.contains(RayTracingPipelineFlags::SPHERES)
    }

    /// Returns whether the device builds and traces the geometry of
    /// [`BlasGeometry::linear_swept_spheres`](crate::BlasGeometry::linear_swept_spheres).
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`BlasGeometry::linear_swept_spheres`](crate::BlasGeometry::linear_swept_spheres).
    #[must_use]
    pub fn linear_swept_spheres(self) -> bool {
        self.geometries
            .contains(RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES)
    }

    /// Returns whether the device builds and traces triangles with the
    /// micromap of
    /// [`BlasGeometry::with_opacity_micromap`](crate::BlasGeometry::with_opacity_micromap),
    /// which a Direct3D 12 device and a CPU device never do.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`BlasGeometry::with_opacity_micromap`](crate::BlasGeometry::with_opacity_micromap).
    #[must_use]
    pub fn opacity_micromaps(self) -> bool {
        self.geometries
            .contains(RayTracingPipelineFlags::OPACITY_MICROMAPS)
    }
}

#[cfg(test)]
mod tests;
