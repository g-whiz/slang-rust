use crate::device::DeviceInfo;
use crate::error::{Error, Operation, Result, check_feature};

bitflags::bitflags! {
    /// The kinds of contents of an acceleration structure, beyond triangles
    /// and boxes, that a ray tracing pipeline can trace, which a caller
    /// combines with `|`.
    ///
    /// A pipeline traces only the kinds that it was created with.
    /// [`CommandQueue::submit`](crate::CommandQueue::submit) refuses a
    /// command buffer in which a pipeline without a flag traces a structure
    /// whose contents need it. A ray query of a compute kernel needs no flag.
    ///
    /// Each flag needs a feature of the device, and
    /// [`Device::create_ray_tracing_pipeline`](crate::Device::create_ray_tracing_pipeline)
    /// refuses a flag without its feature.
    ///
    /// # Examples
    ///
    /// This example names the flags that a device offers for spheres and
    /// opacity micromaps. It needs a GPU driver at run time, so it is
    /// compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{Device, DeviceDesc, RayTracingPipelineFlags};
    ///
    /// let device = Device::new(&DeviceDesc::new(GlobalSession::new()?))?;
    /// let mut flags = RayTracingPipelineFlags::empty();
    /// flags.set(RayTracingPipelineFlags::SPHERES, device.info().spheres());
    /// flags.set(
    ///     RayTracingPipelineFlags::OPACITY_MICROMAPS,
    ///     device.info().opacity_micromaps(),
    /// );
    /// println!("{flags:?}");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct RayTracingPipelineFlags: u32 {
        /// The pipeline traces spheres, which needs
        /// [`DeviceInfo::spheres`].
        ///
        /// No test of this crate has run spheres on Vulkan or Direct3D 12
        /// hardware.
        const SPHERES = 1 << 2;
        /// The pipeline traces linear swept spheres, which needs
        /// [`DeviceInfo::linear_swept_spheres`].
        ///
        /// No test of this crate has run linear swept spheres on Vulkan or
        /// Direct3D 12 hardware.
        const LINEAR_SWEPT_SPHERES = 1 << 3;
        /// The pipeline traces triangles with opacity micromaps, which needs
        /// [`DeviceInfo::opacity_micromaps`].
        const OPACITY_MICROMAPS = 1 << 6;
    }
}

/// The name of the feature of slang-rhi that each flag needs, and what tells
/// whether a device offers it.
type FlagFeature = (
    RayTracingPipelineFlags,
    &'static str,
    fn(&DeviceInfo) -> bool,
);

/// The feature of every flag.
const FEATURES: [FlagFeature; 3] = [
    (
        RayTracingPipelineFlags::SPHERES,
        "AccelerationStructureSpheres",
        DeviceInfo::spheres,
    ),
    (
        RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES,
        "AccelerationStructureLinearSweptSpheres",
        DeviceInfo::linear_swept_spheres,
    ),
    (
        RayTracingPipelineFlags::OPACITY_MICROMAPS,
        "OpacityMicromap",
        DeviceInfo::opacity_micromaps,
    ),
];

impl RayTracingPipelineFlags {
    /// Returns the flags whose features the device of `info` offers.
    pub(super) fn offered_by(info: &DeviceInfo) -> Self {
        FEATURES
            .into_iter()
            .filter(|(_, _, offers)| offers(info))
            .map(|(flag, _, _)| flag)
            .collect()
    }

    pub(super) fn to_raw(self) -> slang_rhi_sys::RayTracingPipelineFlags {
        slang_rhi_sys::RayTracingPipelineFlags(self.bits().cast_signed())
    }

    /// Returns the names of the flags, joined with `|`.
    pub(crate) fn names(self) -> String {
        let names: Vec<&str> = self.iter_names().map(|(name, _)| name).collect();
        names.join(" | ")
    }
}

/// Checks that `flags`, the flags of a new pipeline, holds only defined flags
/// and only flags of `offered`, those whose features the device offers.
pub(super) fn check_flags(
    flags: RayTracingPipelineFlags,
    offered: RayTracingPipelineFlags,
) -> Result<()> {
    let operation = Operation::CreateRayTracingPipeline;
    let unknown = flags.bits() & !RayTracingPipelineFlags::all().bits();
    if unknown != 0 {
        return Err(Error::invalid(
            operation,
            format!("the pipeline flags hold the unknown bits {unknown:#x}"),
        ));
    }
    for (flag, feature, _) in FEATURES {
        check_feature(
            !flags.contains(flag) || offered.contains(flag),
            feature,
            operation,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{FEATURES, RayTracingPipelineFlags, check_flags};
    use crate::ErrorKind;
    use crate::error::Operation;

    #[test]
    fn each_flag_has_the_value_of_the_header() {
        use slang_rhi_sys::RayTracingPipelineFlags as Raw;
        for (flag, raw) in [
            (RayTracingPipelineFlags::empty(), Raw::None),
            (RayTracingPipelineFlags::SPHERES, Raw::EnableSpheres),
            (
                RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES,
                Raw::EnableLinearSweptSpheres,
            ),
            (
                RayTracingPipelineFlags::OPACITY_MICROMAPS,
                Raw::EnableOpacityMicromaps,
            ),
        ] {
            assert_eq!(flag.to_raw(), raw);
        }
    }

    #[test]
    fn every_flag_names_the_feature_that_it_needs() {
        let named: RayTracingPipelineFlags =
            FEATURES.into_iter().map(|(flag, _, _)| flag).collect();
        assert_eq!(named, RayTracingPipelineFlags::all());
    }

    #[test]
    fn check_flags_takes_only_the_offered_flags_and_names_the_missing_feature() {
        check_flags(
            RayTracingPipelineFlags::empty(),
            RayTracingPipelineFlags::empty(),
        )
        .expect("no flag needs a feature");
        for (flag, feature, _) in FEATURES {
            check_flags(flag, flag).expect("the device offers the feature");
            let error = check_flags(
                RayTracingPipelineFlags::all(),
                RayTracingPipelineFlags::all() - flag,
            )
            .expect_err("the device lacks one feature");
            assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
            assert_eq!(error.operation(), Operation::CreateRayTracingPipeline);
            assert!(
                error.to_string().contains(&format!("feature {feature},")),
                "{error}"
            );
        }
        let unknown = RayTracingPipelineFlags::from_bits_retain(1 << 31);
        let error = check_flags(unknown, RayTracingPipelineFlags::all())
            .expect_err("the bit is not a flag");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
        assert!(error.to_string().contains("0x80000000"), "{error}");
    }

    #[test]
    fn names_joins_the_names_of_the_flags() {
        let flags = RayTracingPipelineFlags::SPHERES | RayTracingPipelineFlags::OPACITY_MICROMAPS;
        assert_eq!(flags.names(), "SPHERES | OPACITY_MICROMAPS");
    }
}
