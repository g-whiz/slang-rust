use super::{FEATURES, Feature, check, rhi_flags, rhi_intersection};
use crate::error::ErrorKind;
use crate::ray_tracing::{BuiltInIntersection, RayTracingPipelineFlags};

#[test]
fn each_flag_maps_to_the_flag_of_slang_rhi_of_its_name() {
    for (name, flag) in RayTracingPipelineFlags::all().iter_names() {
        assert_eq!(
            Some(rhi_flags(flag)),
            slang_rhi::RayTracingPipelineFlags::from_name(name)
        );
    }
    assert!(rhi_flags(RayTracingPipelineFlags::empty()).is_empty());
}

#[test]
fn each_built_in_intersection_maps_to_that_of_slang_rhi_of_its_name() {
    assert_eq!(
        rhi_intersection(BuiltInIntersection::Spheres),
        slang_rhi::BuiltInIntersection::Spheres
    );
    assert_eq!(
        rhi_intersection(BuiltInIntersection::LinearSweptSpheres),
        slang_rhi::BuiltInIntersection::LinearSweptSpheres
    );
}

#[test]
fn a_missing_feature_is_named_and_an_offered_one_passes() {
    const ALL: RayTracingPipelineFlags = RayTracingPipelineFlags::all();
    let none = RayTracingPipelineFlags::empty();
    check(none, none, "Adapter", "build").expect("nothing is needed");
    check(ALL, ALL, "Adapter", "build").expect("everything is offered");
    for Feature { flag, name, .. } in FEATURES {
        check(ALL - flag, ALL - flag, "Adapter", "build").expect("the rest is offered");
        let error = check(ALL, ALL - flag, "Adapter", "build").expect_err("one is missing");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert_eq!(
            error.to_string(),
            format!("cannot build: the device on Adapter lacks the feature {name} of slang-rhi")
        );
    }
}
