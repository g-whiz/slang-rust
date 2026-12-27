//! The tests of the errors that spheres, linear swept spheres, and opacity
//! micromaps give on a device without them, on either backend. They never
//! skip for one of these features, and on a device that offers it they check
//! that the build succeeds.

#[cfg(feature = "wgpu")]
use slango::AdapterSelection;
use slango::{
    Blas, BlasGeometry, BlasOptions, BuiltInIntersection, ErrorKind, HitGroup,
    LinearSweptSpheresIndexing, OpacityMicromapEntry, OpacityMicromapIndex, RayTracingPipeline,
    RayTracingPipelineFlags,
};
#[cfg(feature = "rhi")]
use slango::{Instance, InstanceFlags, Tlas, TlasOptions};

use super::refused;
#[cfg(feature = "wgpu")]
use crate::common::device_on;
use crate::common::load;
#[cfg(feature = "rhi")]
use crate::common::{RayTracingFeature, ray_tracing_device, rhi_device_info};

/// A ray generation entry point that traces no ray, and a closest-hit entry
/// point.
const PROGRAM: &str = r#"
[raypayload]
struct Payload { float value : read(caller) : write(caller, closesthit); };

RWStructuredBuffer<float> results;

[shader("raygeneration")]
void rayGen() { results[DispatchRaysIndex().x] = 1.0; }

[shader("closesthit")]
void hit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
{
    payload.value = 1.0;
}
"#;

/// Returns the detail of the refusal on the device named `adapter`, which
/// lacks the feature `feature` of slang-rhi.
#[cfg(feature = "rhi")]
fn problem(adapter: &str, feature: &str) -> String {
    format!("the device on {adapter} lacks the feature {feature} of slang-rhi")
}

#[cfg(feature = "wgpu")]
fn problem(_adapter: &str, _feature: &str) -> String {
    "ray tracing needs the feature `rhi` of slango, and this build has the feature `wgpu`"
        .to_owned()
}

#[cfg(feature = "rhi")]
#[test]
fn the_support_of_the_special_geometries_is_what_slang_rhi_reports() {
    let Some(device) = ray_tracing_device(
        "the_support_of_the_special_geometries_is_what_slang_rhi_reports",
        &[],
    ) else {
        return;
    };
    let support = device.ray_tracing_support();
    let info = rhi_device_info();
    assert_eq!(
        (
            support.spheres(),
            support.linear_swept_spheres(),
            support.opacity_micromaps()
        ),
        (
            info.spheres(),
            info.linear_swept_spheres(),
            info.opacity_micromaps()
        )
    );
}

#[cfg(feature = "wgpu")]
#[test]
fn the_backend_wgpu_offers_no_special_geometry() {
    let support = device_on(AdapterSelection::Default).ray_tracing_support();
    assert!(!support.spheres());
    assert!(!support.linear_swept_spheres());
    assert!(!support.opacity_micromaps());
}

#[test]
fn each_special_geometry_and_flag_is_unsupported_without_its_feature() {
    #[cfg(feature = "wgpu")]
    let device = device_on(AdapterSelection::Default);
    #[cfg(feature = "rhi")]
    let Some(device) = ray_tracing_device(
        "each_special_geometry_and_flag_is_unsupported_without_its_feature",
        &[
            RayTracingFeature::AccelerationStructures,
            RayTracingFeature::Pipelines,
        ],
    ) else {
        return;
    };
    let support = device.ray_tracing_support();
    let points = [[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [0.0, 1.0, 1.0]];
    let entries = [OpacityMicromapEntry::two_state(0, &[1])];
    let cases = [
        (
            support.spheres(),
            "AccelerationStructureSpheres",
            BlasGeometry::spheres(&points, &[1.0; 3]),
            RayTracingPipelineFlags::SPHERES,
            Some(BuiltInIntersection::Spheres),
        ),
        (
            support.linear_swept_spheres(),
            "AccelerationStructureLinearSweptSpheres",
            BlasGeometry::linear_swept_spheres(
                &points,
                &[1.0; 3],
                &[0, 1],
                LinearSweptSpheresIndexing::Successive,
            ),
            RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES,
            Some(BuiltInIntersection::LinearSweptSpheres),
        ),
        (
            support.opacity_micromaps(),
            "OpacityMicromap",
            BlasGeometry::triangles(&points)
                .with_opacity_micromap(&entries, &[OpacityMicromapIndex::Entry(0)]),
            RayTracingPipelineFlags::OPACITY_MICROMAPS,
            None,
        ),
    ];
    let module = load(&device, PROGRAM);
    for (offered, feature, geometry, flags, intersection) in cases {
        let blas = Blas::new(&device, &[geometry], &BlasOptions::default());
        let mut builder = RayTracingPipeline::builder(&module)
            .ray_generation("rayGen")
            .hit_group(HitGroup::new("group").with_closest_hit("hit"))
            .flags(flags)
            .max_payload_size(4)
            .max_attribute_size(8);
        if let Some(intersection) = intersection {
            builder = builder.built_in_intersection("group", intersection);
        }
        let pipeline = builder.build();
        if offered {
            blas.expect("the device builds the geometry");
            pipeline.expect("the device creates the pipeline");
            continue;
        }
        let problem = problem(device.adapter_name(), feature);
        assert_eq!(
            refused(blas, ErrorKind::Unsupported),
            format!("cannot build a bottom-level acceleration structure: {problem}")
        );
        assert_eq!(
            refused(pipeline, ErrorKind::Unsupported),
            format!("cannot create a ray tracing pipeline: {problem}")
        );
    }
}

#[cfg(feature = "rhi")]
#[test]
fn an_instance_forces_two_states_only_on_a_device_with_micromaps() {
    let Some(device) = ray_tracing_device(
        "an_instance_forces_two_states_only_on_a_device_with_micromaps",
        &[RayTracingFeature::AccelerationStructures],
    ) else {
        return;
    };
    let near = super::triangle(0.0, 1.0);
    let blas = Blas::new(
        &device,
        &[BlasGeometry::triangles(&near)],
        &BlasOptions::default(),
    )
    .expect("the bottom-level structure builds");
    let plain = Instance::new(&blas);
    let forced = plain.with_flags(InstanceFlags::FORCE_OPACITY_MICROMAP_2_STATE);
    let options = TlasOptions::default().with_allow_update(true);
    let tlas = Tlas::new(&device, &[plain], &options).expect("the top-level structure builds");
    let built = Tlas::new(&device, &[forced], &options);
    let updated = tlas.update(&[forced]);
    if device.ray_tracing_support().opacity_micromaps() {
        built.expect("the device takes the flag");
        updated.expect("the device takes the flag");
        return;
    }
    let problem = problem(device.adapter_name(), "OpacityMicromap");
    assert_eq!(
        refused(built, ErrorKind::Unsupported),
        format!("cannot build a top-level acceleration structure: {problem}")
    );
    assert_eq!(
        refused(updated, ErrorKind::Unsupported),
        format!("cannot update an acceleration structure: {problem}")
    );
}

#[test]
fn data_that_only_slang_rhi_checks_is_unsupported_without_the_feature() {
    #[cfg(feature = "wgpu")]
    let device = device_on(AdapterSelection::Default);
    #[cfg(feature = "rhi")]
    let Some(device) = ray_tracing_device(
        "data_that_only_slang_rhi_checks_is_unsupported_without_the_feature",
        &[],
    ) else {
        return;
    };
    let kind = if device.ray_tracing_support().spheres() {
        ErrorKind::InvalidArgument
    } else {
        ErrorKind::Unsupported
    };
    let spheres = BlasGeometry::spheres(&[[0.0; 3]], &[-1.0]);
    refused(
        Blas::new(&device, &[spheres], &BlasOptions::default()),
        kind,
    );
}

#[test]
fn bad_arguments_are_refused_before_a_missing_feature() {
    #[cfg(feature = "wgpu")]
    let device = device_on(AdapterSelection::Default);
    #[cfg(feature = "rhi")]
    let Some(device) =
        ray_tracing_device("bad_arguments_are_refused_before_a_missing_feature", &[])
    else {
        return;
    };
    let blas = Blas::new(
        &device,
        &[BlasGeometry::spheres(&[[0.0; 3]], &[1.0]).with_indices(&[0])],
        &BlasOptions::default(),
    );
    assert_eq!(
        refused(blas, ErrorKind::InvalidArgument),
        "cannot build a bottom-level acceleration structure: the geometry 0 of the bottom-level acceleration structure holds spheres and has indices, which only triangles take"
    );
    let pipeline = RayTracingPipeline::builder(&load(&device, PROGRAM))
        .ray_generation("rayGen")
        .hit_group(HitGroup::new("group").with_closest_hit("hit"))
        .built_in_intersection("group", BuiltInIntersection::Spheres)
        .max_payload_size(4)
        .max_attribute_size(8)
        .build();
    assert_eq!(
        refused(pipeline, ErrorKind::InvalidArgument),
        "cannot create a ray tracing pipeline: the hit group `group` has the built-in intersection Spheres, which needs the flag SPHERES, so set it with `flags`"
    );
    let twice = RayTracingPipeline::builder(&load(&device, PROGRAM))
        .ray_generation("rayGen")
        .hit_group(HitGroup::new("group").with_closest_hit("hit"))
        .built_in_intersection("group", BuiltInIntersection::LinearSweptSpheres)
        .built_in_intersection("group", BuiltInIntersection::Spheres)
        .flags(RayTracingPipelineFlags::SPHERES)
        .max_payload_size(4)
        .max_attribute_size(8)
        .build();
    assert_eq!(
        refused(twice, ErrorKind::InvalidArgument),
        "cannot create a ray tracing pipeline: `built_in_intersection` names the hit group `group` twice"
    );
}
