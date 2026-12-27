use std::fmt;

use super::{HitGroup, Lists, first_duplicate, invalid};
use crate::acceleration::Needs;
use crate::call::{Argument, Arguments, Heap, Subject};
use crate::error::Result;

bitflags::bitflags! {
    /// The kinds of geometry beside triangles and boxes that a
    /// [`RayTracingPipeline`](crate::RayTracingPipeline) can trace, which a
    /// program combines with `|`.
    ///
    /// A pipeline has none of them unless
    /// [`RayTracingPipelineBuilder::flags`](crate::RayTracingPipelineBuilder::flags)
    /// sets them, and [`Trace::dispatch`](crate::Trace::dispatch) and
    /// [`Trace::record`](crate::Trace::record) refuse a [`Tlas`](crate::Tlas)
    /// with geometry whose flag the pipeline lacks, also one in a
    /// [`ResourceTable`](crate::ResourceTable) of the trace when the code
    /// reaches resources through handles. A kernel with a ray query
    /// needs no flag.
    ///
    /// # Examples
    ///
    /// ```
    /// use slango::RayTracingPipelineFlags;
    ///
    /// let flags = RayTracingPipelineFlags::SPHERES | RayTracingPipelineFlags::OPACITY_MICROMAPS;
    /// assert!(flags.contains(RayTracingPipelineFlags::SPHERES));
    /// assert!(!flags.contains(RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES));
    /// ```
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct RayTracingPipelineFlags: u32 {
        /// The pipeline traces the spheres of
        /// [`BlasGeometry::spheres`](crate::BlasGeometry::spheres), on a
        /// device that offers
        /// [`RayTracingSupport::spheres`](crate::RayTracingSupport::spheres).
        const SPHERES = 1;
        /// The pipeline traces the segments of
        /// [`BlasGeometry::linear_swept_spheres`](crate::BlasGeometry::linear_swept_spheres),
        /// on a device that offers
        /// [`RayTracingSupport::linear_swept_spheres`](crate::RayTracingSupport::linear_swept_spheres).
        const LINEAR_SWEPT_SPHERES = 1 << 1;
        /// The pipeline traces triangles with the micromap of
        /// [`BlasGeometry::with_opacity_micromap`](crate::BlasGeometry::with_opacity_micromap),
        /// on a device that offers
        /// [`RayTracingSupport::opacity_micromaps`](crate::RayTracingSupport::opacity_micromaps).
        const OPACITY_MICROMAPS = 1 << 2;
    }
}

/// The names of some flags, joined with `|`, for the text of an error.
struct Names(RayTracingPipelineFlags);

impl fmt::Display for Names {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (position, (name, _)) in self.0.iter_names().enumerate() {
            if position > 0 {
                f.write_str(" | ")?;
            }
            f.write_str(name)?;
        }
        Ok(())
    }
}

/// The intersection that the graphics API computes for a kind of geometry
/// that is neither triangles nor boxes, which
/// [`RayTracingPipelineBuilder::built_in_intersection`](crate::RayTracingPipelineBuilder::built_in_intersection)
/// gives to a hit group.
///
/// The enumeration is non-exhaustive, so a later version can add
/// intersections, and a `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of
/// [`RayTracingPipelineBuilder::built_in_intersection`](crate::RayTracingPipelineBuilder::built_in_intersection).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BuiltInIntersection {
    /// The intersection with the spheres of
    /// [`BlasGeometry::spheres`](crate::BlasGeometry::spheres).
    Spheres,
    /// The intersection with the segments of
    /// [`BlasGeometry::linear_swept_spheres`](crate::BlasGeometry::linear_swept_spheres).
    LinearSweptSpheres,
}

impl BuiltInIntersection {
    /// Returns the flag of a pipeline whose hit group has the intersection.
    fn flag(self) -> RayTracingPipelineFlags {
        match self {
            Self::Spheres => RayTracingPipelineFlags::SPHERES,
            Self::LinearSweptSpheres => RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES,
        }
    }
}

/// Checks the flags of a builder and that each of its built-in intersections
/// names a hit group of its own without an intersection entry point and has
/// its flag.
pub(super) fn check_geometry_settings(lists: &Lists) -> Result<()> {
    if RayTracingPipelineFlags::from_bits(lists.flags.bits()).is_none() {
        return Err(invalid(format!(
            "`flags` is {:#x}, with a bit that no flag of a ray tracing pipeline defines",
            lists.flags.bits()
        )));
    }
    let names = lists.built_in_intersections.iter().map(|(name, _)| &**name);
    if let Some(name) = first_duplicate(names) {
        return Err(invalid(format!(
            "`built_in_intersection` names the hit group `{}` twice",
            name.escape_default()
        )));
    }
    for (name, intersection) in &lists.built_in_intersections {
        let Some(group) = lists.hit_groups.iter().find(|group| group.name() == name) else {
            return Err(invalid(format!(
                "`built_in_intersection` names the hit group `{}`, which the builder does not have",
                name.escape_default()
            )));
        };
        check_without_entry_point(group)?;
        let flag = intersection.flag();
        if !lists.flags.contains(flag) {
            return Err(invalid(format!(
                "the hit group `{name}` has the built-in intersection {intersection:?}, which needs the flag {}, so set it with `flags`",
                Names(flag)
            )));
        }
    }
    Ok(())
}

fn check_without_entry_point(group: &HitGroup) -> Result<()> {
    match group.intersection() {
        Some(entry_point) => Err(invalid(format!(
            "the hit group `{}` has the intersection entry point `{entry_point}` and a built-in intersection, which exclude each other",
            group.name()
        ))),
        None => Ok(()),
    }
}

/// Fails with [`InvalidArgument`](crate::ErrorKind::InvalidArgument) on the
/// first top-level acceleration structure among `arguments` that holds
/// geometry whose flag is not among `flags`, the flags of the pipeline of the
/// trace `subject`, and then on the first one in the tables of `heap` when the
/// code reads the bindless heap, because it can reach any of them.
pub(super) fn check_traced_geometry<N: AsRef<str>, B, V, S, A, M>(
    subject: Subject<'_>,
    flags: RayTracingPipelineFlags,
    arguments: &Arguments<N, B, V, S, A, M>,
    heap: Heap<'_>,
) -> Result<()> {
    let check = |needs: &Needs, place: &dyn fmt::Display| {
        let missing = needs.get() - flags;
        if missing.is_empty() {
            return Ok(());
        }
        Err(subject.invalid(format!(
            "{place} of {subject} holds geometry that needs {} of `RayTracingPipelineFlags`, which the pipeline lacks, so set it with `RayTracingPipelineBuilder::flags`",
            Names(missing)
        )))
    };
    for (path, argument) in arguments {
        let Argument::Tlas(bound) = argument else {
            continue;
        };
        check(
            &bound.needs,
            &format_args!(
                "the acceleration structure bound to the parameter `{}`",
                path.as_ref()
            ),
        )?;
    }
    if heap.uses {
        for structure in heap.structures() {
            check(
                &structure.needs,
                &format_args!(
                    "an acceleration structure in a resource table of the {}",
                    subject.request()
                ),
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
