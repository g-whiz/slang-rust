use slang_rhi::DeviceInfo;

use super::device::Device;
use crate::error::{Error, ErrorKind, Result};
use crate::ray_tracing::{BuiltInIntersection, RayTracingPipelineFlags};

/// The feature of slang-rhi that a flag of a pipeline needs.
#[derive(Clone, Copy)]
struct Feature {
    flag: RayTracingPipelineFlags,
    /// The flag of slang-rhi of the same meaning.
    rhi_flag: slang_rhi::RayTracingPipelineFlags,
    /// The name of the feature in slang-rhi.
    name: &'static str,
    /// Returns whether a device offers the feature.
    is_offered: fn(&DeviceInfo) -> bool,
}

/// The feature of every flag.
const FEATURES: [Feature; 3] = [
    Feature {
        flag: RayTracingPipelineFlags::SPHERES,
        rhi_flag: slang_rhi::RayTracingPipelineFlags::SPHERES,
        name: "AccelerationStructureSpheres",
        is_offered: DeviceInfo::spheres,
    },
    Feature {
        flag: RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES,
        rhi_flag: slang_rhi::RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES,
        name: "AccelerationStructureLinearSweptSpheres",
        is_offered: DeviceInfo::linear_swept_spheres,
    },
    Feature {
        flag: RayTracingPipelineFlags::OPACITY_MICROMAPS,
        rhi_flag: slang_rhi::RayTracingPipelineFlags::OPACITY_MICROMAPS,
        name: "OpacityMicromap",
        is_offered: DeviceInfo::opacity_micromaps,
    },
];

/// Returns the flags whose features the device of `info` offers.
pub(super) fn offered(info: &DeviceInfo) -> RayTracingPipelineFlags {
    FEATURES
        .into_iter()
        .filter(|feature| (feature.is_offered)(info))
        .map(|feature| feature.flag)
        .collect()
}

/// Returns the flags of slang-rhi of `flags`.
pub(super) fn rhi_flags(flags: RayTracingPipelineFlags) -> slang_rhi::RayTracingPipelineFlags {
    FEATURES
        .into_iter()
        .filter(|feature| flags.contains(feature.flag))
        .map(|feature| feature.rhi_flag)
        .collect()
}

pub(super) fn rhi_intersection(
    intersection: BuiltInIntersection,
) -> slang_rhi::BuiltInIntersection {
    match intersection {
        BuiltInIntersection::Spheres => slang_rhi::BuiltInIntersection::Spheres,
        BuiltInIntersection::LinearSweptSpheres => {
            slang_rhi::BuiltInIntersection::LinearSweptSpheres
        }
    }
}

/// Fails with [`ErrorKind::Unsupported`] on the first flag of `needs` that is
/// not among `offered`, the flags whose features the device on the adapter
/// `adapter` offers.
fn check(
    needs: RayTracingPipelineFlags,
    offered: RayTracingPipelineFlags,
    adapter: &str,
    operation: &'static str,
) -> Result<()> {
    let missing = needs - offered;
    let feature = FEATURES
        .into_iter()
        .find(|feature| missing.contains(feature.flag));
    match feature {
        Some(Feature { name, .. }) => Err(Error::new(ErrorKind::Unsupported, operation)
            .with_detail(format!(
                "the device on {adapter} lacks the feature {name} of slang-rhi"
            ))),
        None => Ok(()),
    }
}

impl Device {
    /// Fails with [`ErrorKind::Unsupported`] before any call into slang-rhi
    /// when the device lacks the feature of a flag of `needs`.
    pub(crate) fn check_geometry_features(
        &self,
        needs: RayTracingPipelineFlags,
        operation: &'static str,
    ) -> Result<()> {
        check(needs, offered(self.info()), self.adapter_name(), operation)
    }
}

#[cfg(test)]
mod tests;
