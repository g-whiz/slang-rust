use super::{Offer, refuse};
use crate::device::DeviceType;

#[test]
fn the_device_type_of_the_platform_offers_rendering_textures_and_samplers() {
    assert!(
        refuse(
            DeviceType::Platform,
            Offer::Rendering,
            "create a render pipeline"
        )
        .is_ok()
    );
    assert!(refuse(DeviceType::Platform, Offer::Textures, "create a texture").is_ok());
}

#[cfg(feature = "cuda")]
#[test]
fn a_cuda_device_refuses_render_pipelines_and_offers_textures_and_samplers() {
    let error = refuse(
        DeviceType::Cuda,
        Offer::Rendering,
        "create a render pipeline",
    )
    .expect_err("CUDA has no render pipelines");
    assert_eq!(error.kind(), crate::ErrorKind::Unsupported);
    assert_eq!(
        error.to_string(),
        "cannot create a render pipeline: a device of the type CUDA offers no render pipelines"
    );
    assert!(refuse(DeviceType::Cuda, Offer::Textures, "create a texture").is_ok());
}

#[cfg(feature = "cpu")]
#[test]
fn a_cpu_device_refuses_render_pipelines_textures_and_samplers() {
    let rendering = refuse(
        DeviceType::Cpu,
        Offer::Rendering,
        "create a render pipeline",
    )
    .expect_err("the CPU has no render pipelines");
    assert_eq!(rendering.kind(), crate::ErrorKind::Unsupported);
    assert_eq!(
        rendering.to_string(),
        "cannot create a render pipeline: a device of the type CPU offers no render pipelines"
    );
    let textures = refuse(DeviceType::Cpu, Offer::Textures, "create a sampler")
        .expect_err("the CPU has no samplers");
    assert_eq!(textures.kind(), crate::ErrorKind::Unsupported);
    assert_eq!(
        textures.to_string(),
        "cannot create a sampler: a device of the type CPU offers no textures or samplers"
    );
}
