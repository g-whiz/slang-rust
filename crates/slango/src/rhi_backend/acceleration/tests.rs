use slang_rhi::{AccelerationStructureBuildFlags, AccelerationStructureGeometryFlags, DeviceType};

use super::{build_flags, check_references, geometry_flags, instance_flags, record_ordered};
use crate::acceleration::{BuildOptions, BuildPreference, InstanceFlags};
use crate::error::ErrorKind;

fn options(
    allow_update: bool,
    allow_compaction: bool,
    preference: BuildPreference,
) -> BuildOptions {
    BuildOptions {
        allow_update,
        allow_compaction,
        preference,
    }
}

#[test]
fn each_option_of_a_build_maps_to_its_build_flag() {
    let cases = [
        (
            options(false, false, BuildPreference::FastTrace),
            AccelerationStructureBuildFlags::PREFER_FAST_TRACE,
        ),
        (
            options(false, false, BuildPreference::FastBuild),
            AccelerationStructureBuildFlags::PREFER_FAST_BUILD,
        ),
        (
            options(true, false, BuildPreference::FastTrace),
            AccelerationStructureBuildFlags::PREFER_FAST_TRACE
                | AccelerationStructureBuildFlags::ALLOW_UPDATE,
        ),
        (
            options(false, true, BuildPreference::FastBuild),
            AccelerationStructureBuildFlags::PREFER_FAST_BUILD
                | AccelerationStructureBuildFlags::ALLOW_COMPACTION,
        ),
    ];
    for (options, flags) in cases {
        assert_eq!(build_flags(options), flags, "{options:?}");
    }
}

#[test]
fn an_opaque_geometry_gets_the_flag_opaque_and_another_gets_none() {
    assert_eq!(
        geometry_flags(true),
        AccelerationStructureGeometryFlags::OPAQUE
    );
    assert_eq!(
        geometry_flags(false),
        AccelerationStructureGeometryFlags::empty()
    );
}

#[test]
fn each_flag_of_an_instance_maps_to_the_flag_of_slang_rhi_of_its_name() {
    let cases = [
        (
            InstanceFlags::TRIANGLE_FACING_CULL_DISABLE,
            slang_rhi::AccelerationStructureInstanceFlags::TRIANGLE_FACING_CULL_DISABLE,
        ),
        (
            InstanceFlags::TRIANGLE_FRONT_COUNTER_CLOCKWISE,
            slang_rhi::AccelerationStructureInstanceFlags::TRIANGLE_FRONT_COUNTER_CLOCKWISE,
        ),
        (
            InstanceFlags::FORCE_OPAQUE,
            slang_rhi::AccelerationStructureInstanceFlags::FORCE_OPAQUE,
        ),
        (
            InstanceFlags::NO_OPAQUE,
            slang_rhi::AccelerationStructureInstanceFlags::NO_OPAQUE,
        ),
        (
            InstanceFlags::FORCE_OPACITY_MICROMAP_2_STATE,
            slang_rhi::AccelerationStructureInstanceFlags::FORCE_OPACITY_MICROMAP_2_STATE,
        ),
    ];
    for (flags, rhi) in cases {
        assert_eq!(instance_flags(flags), rhi, "{flags:?}");
    }
    assert_eq!(
        instance_flags(InstanceFlags::all()),
        slang_rhi::AccelerationStructureInstanceFlags::all()
    );
}

#[test]
fn only_a_cuda_device_refuses_an_update_with_another_bottom_level_structure() {
    let error = check_references(DeviceType::Cuda, Some(2)).expect_err("OptiX cannot change it");
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert!(
        error
            .to_string()
            .contains("the instance 2 names another bottom-level acceleration structure"),
        "{error}"
    );
    check_references(DeviceType::Cuda, None).expect("the same structures");
    for device_type in [DeviceType::Vulkan, DeviceType::D3d12] {
        check_references(device_type, Some(2)).expect("an update may change the structure");
    }
}

#[test]
fn a_barrier_follows_an_update_and_no_first_build() {
    let recorded = |source: Option<&()>| {
        let mut calls = Vec::new();
        record_ordered(
            &mut calls,
            source,
            |calls| {
                calls.push("build");
                Ok(())
            },
            |calls| calls.push("barrier"),
        )
        .expect("the build is recorded");
        calls
    };
    assert_eq!(recorded(Some(&())), ["build", "barrier"], "an update");
    assert_eq!(recorded(None), ["build"], "a first build");
}
