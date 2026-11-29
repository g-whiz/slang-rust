use slang_rhi::{BuildFlags, GeometryFlags};

use super::{build_flags, geometry_flags, instance_flags};
use crate::acceleration::{BuildOptions, BuildPreference, InstanceFlags};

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
            BuildFlags::PREFER_FAST_TRACE,
        ),
        (
            options(false, false, BuildPreference::FastBuild),
            BuildFlags::PREFER_FAST_BUILD,
        ),
        (
            options(true, false, BuildPreference::FastTrace),
            BuildFlags::PREFER_FAST_TRACE | BuildFlags::ALLOW_UPDATE,
        ),
        (
            options(false, true, BuildPreference::FastBuild),
            BuildFlags::PREFER_FAST_BUILD | BuildFlags::ALLOW_COMPACTION,
        ),
    ];
    for (options, flags) in cases {
        assert_eq!(build_flags(options), flags, "{options:?}");
    }
}

#[test]
fn an_opaque_geometry_gets_the_flag_opaque_and_another_gets_none() {
    assert_eq!(geometry_flags(true), GeometryFlags::OPAQUE);
    assert_eq!(geometry_flags(false), GeometryFlags::empty());
}

#[test]
fn each_flag_of_an_instance_maps_to_the_flag_of_slang_rhi_of_its_name() {
    let cases = [
        (
            InstanceFlags::TRIANGLE_FACING_CULL_DISABLE,
            slang_rhi::InstanceFlags::TRIANGLE_FACING_CULL_DISABLE,
        ),
        (
            InstanceFlags::TRIANGLE_FRONT_COUNTER_CLOCKWISE,
            slang_rhi::InstanceFlags::TRIANGLE_FRONT_COUNTER_CLOCKWISE,
        ),
        (
            InstanceFlags::FORCE_OPAQUE,
            slang_rhi::InstanceFlags::FORCE_OPAQUE,
        ),
        (
            InstanceFlags::NO_OPAQUE,
            slang_rhi::InstanceFlags::NO_OPAQUE,
        ),
    ];
    for (flags, rhi) in cases {
        assert_eq!(instance_flags(flags), rhi, "{flags:?}");
    }
    assert_eq!(
        instance_flags(InstanceFlags::all()),
        slang_rhi::InstanceFlags::all()
    );
}
