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

#[cfg(feature = "neural")]
#[test]
fn the_module_slang_neural_is_refused_on_direct3d_12_only_when_the_options_ask_for_it() {
    use slang_rhi::DeviceType::{D3d12, Vulkan};

    let error = super::neural_source(true, D3d12).expect_err("no layer runs on Direct3D 12");
    assert_eq!(error.kind(), crate::ErrorKind::Unsupported);
    let text = error.to_string();
    assert!(
        text.contains("`neural`") && text.contains("Direct3D 12"),
        "{text}"
    );
    assert_eq!(super::neural_source(false, D3d12).expect("no module"), None);
    assert_eq!(
        super::neural_source(false, Vulkan).expect("no module"),
        None
    );
    let source = super::neural_source(true, Vulkan)
        .expect("Vulkan has pointers")
        .expect("the module");
    assert_eq!(source.name, "slang/neural");
}

#[test]
fn only_a_cpu_device_refuses_indirect_dispatches() {
    let refusal = |device_type| refuse(device_type, Offer::IndirectDispatch, "call a kernel");
    assert!(refusal(DeviceType::Platform).is_ok());
    #[cfg(feature = "cuda")]
    assert!(refusal(DeviceType::Cuda).is_ok());
    #[cfg(feature = "cpu")]
    assert_eq!(
        refusal(DeviceType::Cpu)
            .expect_err("the CPU has no indirect dispatches")
            .to_string(),
        "cannot call a kernel: a device of the type CPU offers no indirect dispatches"
    );
}

#[test]
fn a_device_without_draws_and_written_textures_refuses_the_generation_of_mip_levels() {
    let refusal = |device_type| refuse(device_type, Offer::MipGeneration, "generate");
    assert!(refusal(DeviceType::Platform).is_ok());
    #[cfg(feature = "cuda")]
    assert_eq!(
        refusal(DeviceType::Cuda)
            .expect_err("CUDA writes no texture")
            .to_string(),
        "cannot generate: a device of the type CUDA offers no render pipelines and no textures that a kernel writes"
    );
    #[cfg(feature = "cpu")]
    assert_eq!(
        refusal(DeviceType::Cpu)
            .expect_err("the CPU has no textures")
            .to_string(),
        "cannot generate: a device of the type CPU offers no textures or samplers"
    );
}
