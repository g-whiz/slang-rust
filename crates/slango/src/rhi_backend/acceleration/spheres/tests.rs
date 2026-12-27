use slang_rhi::DeviceType;

use super::{check_optix, rhi_end_caps, rhi_indexing};
use crate::acceleration::{
    BlasGeometry, LinearSweptSpheresEndCaps, LinearSweptSpheresIndexing, check_geometries,
};
use crate::error::{ErrorKind, Result};

const VERTICES: [[f32; 3]; 2] = [[0.0; 3], [1.0; 3]];

fn check(
    device_type: DeviceType,
    indexing: LinearSweptSpheresIndexing,
    end_caps: LinearSweptSpheresEndCaps,
) -> Result<()> {
    let successive = BlasGeometry::linear_swept_spheres(
        &VERTICES,
        &[1.0; 2],
        &[0],
        LinearSweptSpheresIndexing::Successive,
    );
    let indices: &[u32] = match indexing {
        LinearSweptSpheresIndexing::List => &[0, 1],
        LinearSweptSpheresIndexing::Successive => &[0],
    };
    let geometry = BlasGeometry::linear_swept_spheres(&VERTICES, &[1.0; 2], indices, indexing)
        .with_end_caps(end_caps);
    let checked = check_geometries(&[successive, geometry], None).expect("the geometries pass");
    check_optix(device_type, &checked)
}

#[test]
fn only_a_cuda_device_refuses_the_mode_list_and_a_strand_without_end_caps() {
    use LinearSweptSpheresEndCaps::{Chained, None as Open};
    use LinearSweptSpheresIndexing::{List, Successive};

    check(DeviceType::Cuda, Successive, Chained).expect("OptiX takes this form");
    for (indexing, end_caps, problem) in [
        (
            List,
            Chained,
            "has the indexing mode List, which OptiX does not take on a CUDA device, so use `Successive`",
        ),
        (
            Successive,
            Open,
            "has no end caps, which OptiX does not take on a CUDA device, so use `Chained`",
        ),
    ] {
        check(DeviceType::Vulkan, indexing, end_caps).expect("Vulkan takes every form");
        let error = check(DeviceType::Cuda, indexing, end_caps).expect_err("OptiX does not");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert_eq!(
            error.to_string(),
            format!(
                "cannot build a bottom-level acceleration structure: the geometry 1 of the bottom-level acceleration structure {problem}"
            )
        );
    }
}

#[test]
fn each_mode_and_end_cap_maps_to_that_of_slang_rhi_of_its_name() {
    assert_eq!(
        rhi_indexing(LinearSweptSpheresIndexing::List),
        slang_rhi::LinearSweptSpheresIndexingMode::List
    );
    assert_eq!(
        rhi_indexing(LinearSweptSpheresIndexing::Successive),
        slang_rhi::LinearSweptSpheresIndexingMode::Successive
    );
    assert_eq!(
        rhi_end_caps(LinearSweptSpheresEndCaps::None),
        slang_rhi::LinearSweptSpheresEndCaps::None
    );
    assert_eq!(
        rhi_end_caps(LinearSweptSpheresEndCaps::Chained),
        slang_rhi::LinearSweptSpheresEndCaps::Chained
    );
}
