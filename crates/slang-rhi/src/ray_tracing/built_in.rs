use std::ffi::CStr;

use super::RayTracingPipelineFlags;
use crate::device::DeviceType;
use crate::error::{Error, Operation, Result};

/// An intersection test that the device itself provides, for the hit groups
/// of a geometry that is neither triangles nor boxes.
///
/// The enumeration is non-exhaustive, so a later version can add tests, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// This example describes a pipeline that traces spheres:
///
/// ```
/// use slang_rhi::{
///     BuiltInIntersection, HitGroupDesc, RayTracingPipelineDesc, RayTracingPipelineFlags,
///     RayTracingSizes,
/// };
///
/// let hit_groups = [HitGroupDesc::new("spheres")
///     .with_closest_hit("hit")
///     .with_built_in_intersection(BuiltInIntersection::Spheres)];
/// let sizes = RayTracingSizes {
///     max_payload_size: 16,
///     max_attribute_size: 8,
/// };
/// let desc = RayTracingPipelineDesc::new(&hit_groups, sizes)
///     .with_flags(RayTracingPipelineFlags::SPHERES);
/// # let _ = desc;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BuiltInIntersection {
    /// The test of [`AccelerationStructureBuildInputs::Spheres`](crate::AccelerationStructureBuildInputs::Spheres),
    /// which needs [`RayTracingPipelineFlags::SPHERES`].
    Spheres,
    /// The test of
    /// [`AccelerationStructureBuildInputs::LinearSweptSpheres`](crate::AccelerationStructureBuildInputs::LinearSweptSpheres),
    /// which needs [`RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES`].
    LinearSweptSpheres,
}

impl BuiltInIntersection {
    /// Returns the flag that a pipeline with the test needs.
    fn needed_flag(self) -> RayTracingPipelineFlags {
        match self {
            Self::Spheres => RayTracingPipelineFlags::SPHERES,
            Self::LinearSweptSpheres => RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES,
        }
    }

    /// Returns the name by which slang-rhi selects the test on a device of
    /// the type `device_type`, or `None` where the graphics API selects it by
    /// the geometry. Only OptiX has names.
    pub(super) fn name_on(self, device_type: DeviceType) -> Option<&'static CStr> {
        (device_type == DeviceType::Cuda).then_some(match self {
            Self::Spheres => c"__builtin_intersection__sphere",
            Self::LinearSweptSpheres => c"__builtin_intersection__linear_swept_spheres",
        })
    }
}

/// Checks the built-in intersection of the hit group `name`, whose
/// intersection entry point is `entry_point`, for a pipeline of the flags
/// `flags`.
pub(super) fn check_built_in_intersection(
    name: &str,
    intersection: BuiltInIntersection,
    entry_point: Option<&str>,
    flags: RayTracingPipelineFlags,
) -> Result<()> {
    let operation = Operation::CreateRayTracingPipeline;
    if let Some(entry_point) = entry_point {
        return Err(Error::invalid(
            operation,
            format!(
                "the hit group {name:?} has both the intersection entry point {entry_point:?} and the built-in intersection {intersection:?}"
            ),
        ));
    }
    let needed = intersection.needed_flag();
    if !flags.contains(needed) {
        return Err(Error::invalid(
            operation,
            format!(
                "the hit group {name:?} has the built-in intersection {intersection:?}, which needs the pipeline flag {}",
                needed.names()
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;

    #[test]
    fn only_optix_gets_the_name_of_a_built_in_intersection() {
        for (intersection, name) in [
            (
                BuiltInIntersection::Spheres,
                c"__builtin_intersection__sphere",
            ),
            (
                BuiltInIntersection::LinearSweptSpheres,
                c"__builtin_intersection__linear_swept_spheres",
            ),
        ] {
            assert_eq!(intersection.name_on(DeviceType::Cuda), Some(name));
            for device_type in [DeviceType::Vulkan, DeviceType::D3d12] {
                assert_eq!(intersection.name_on(device_type), None);
            }
        }
    }

    #[test]
    fn a_built_in_intersection_needs_its_flag_and_no_entry_point() {
        for (intersection, flag, other) in [
            (
                BuiltInIntersection::Spheres,
                RayTracingPipelineFlags::SPHERES,
                RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES,
            ),
            (
                BuiltInIntersection::LinearSweptSpheres,
                RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES,
                RayTracingPipelineFlags::SPHERES,
            ),
        ] {
            check_built_in_intersection("group", intersection, None, flag).expect("valid");
            for (entry_point, flags, fragment) in [
                (Some("intersect"), flag, "\"intersect\"".to_owned()),
                (None, other, format!("the pipeline flag {}", flag.names())),
            ] {
                let error = check_built_in_intersection("group", intersection, entry_point, flags)
                    .expect_err(&fragment);
                assert_eq!(error.kind(), ErrorKind::InvalidArgument);
                assert_eq!(error.operation(), Operation::CreateRayTracingPipeline);
                assert!(error.to_string().contains(&fragment), "{error}");
                assert!(error.to_string().contains("\"group\""), "{error}");
            }
        }
    }
}
