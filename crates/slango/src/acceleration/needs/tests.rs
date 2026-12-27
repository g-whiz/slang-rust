use super::super::spheres::LinearSweptSpheresIndexing;
use super::super::{Aabb, BlasGeometry, check_geometries};
use super::Needs;
use crate::acceleration::{OpacityMicromapEntry, OpacityMicromapIndex};
use crate::ray_tracing::RayTracingPipelineFlags;

#[test]
fn each_kind_of_geometry_needs_its_flag() {
    let triangle = [[0.0; 3]; 3];
    let boxes = [Aabb::new([0.0; 3], [1.0; 3])];
    let entries = [OpacityMicromapEntry::two_state(0, &[1])];
    let with_micromap = BlasGeometry::triangles(&triangle)
        .with_opacity_micromap(&entries, &[OpacityMicromapIndex::Entry(0)]);
    let cases = [
        (
            vec![BlasGeometry::triangles(&triangle)],
            RayTracingPipelineFlags::empty(),
        ),
        (
            vec![BlasGeometry::aabbs(&boxes)],
            RayTracingPipelineFlags::empty(),
        ),
        (
            vec![BlasGeometry::triangles(&triangle), with_micromap],
            RayTracingPipelineFlags::OPACITY_MICROMAPS,
        ),
        (
            vec![BlasGeometry::spheres(&triangle, &[1.0; 3])],
            RayTracingPipelineFlags::SPHERES,
        ),
        (
            vec![BlasGeometry::linear_swept_spheres(
                &triangle,
                &[1.0; 3],
                &[0],
                LinearSweptSpheresIndexing::Successive,
            )],
            RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES,
        ),
    ];
    for (geometries, needs) in cases {
        let checked = check_geometries(&geometries, None).expect("the check passes");
        assert_eq!(checked.needs(), needs, "{geometries:?}");
    }
}

#[test]
fn a_clone_shares_the_needs_of_its_original_and_a_copy_keeps_its_own() {
    let needs = Needs::default();
    assert!(needs.get().is_empty());
    needs.set(RayTracingPipelineFlags::SPHERES);
    let (clone, copy) = (needs.clone(), needs.copied());
    needs.set(RayTracingPipelineFlags::OPACITY_MICROMAPS);
    assert_eq!(clone.get(), RayTracingPipelineFlags::OPACITY_MICROMAPS);
    assert_eq!(copy.get(), RayTracingPipelineFlags::SPHERES);
}
