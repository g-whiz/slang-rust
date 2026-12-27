use crate::device::DeviceInfo;
use crate::error::{Operation, Result, check_feature};

/// An optional kind of geometry: the name of its feature in slang-rhi, and
/// what tells whether a device offers it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GeometryFeature {
    pub(crate) name: &'static str,
    pub(crate) offered_by: fn(&DeviceInfo) -> bool,
}

impl GeometryFeature {
    pub(crate) const SPHERES: Self = Self {
        name: "AccelerationStructureSpheres",
        offered_by: DeviceInfo::spheres,
    };
    pub(crate) const LINEAR_SWEPT_SPHERES: Self = Self {
        name: "AccelerationStructureLinearSweptSpheres",
        offered_by: DeviceInfo::linear_swept_spheres,
    };
    pub(crate) const OPACITY_MICROMAPS: Self = Self {
        name: "OpacityMicromap",
        offered_by: DeviceInfo::opacity_micromaps,
    };

    /// Checks that the device of `info` offers the kind of geometry.
    pub(crate) fn check(self, info: &DeviceInfo, operation: Operation) -> Result<()> {
        check_feature((self.offered_by)(info), self.name, operation)
    }
}
