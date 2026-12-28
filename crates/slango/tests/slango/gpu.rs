use std::hash::{BuildHasher as _, BuildHasherDefault, DefaultHasher};

use slango::{AdapterSelection, Device, DeviceOptions, DeviceType, ErrorKind};

#[cfg(feature = "unstable-wgpu-30")]
use crate::common::assert_limits_follow_the_adapter;
use crate::common::device_on;
#[cfg(feature = "wgpu")]
use crate::common::instance;

#[cfg(test)]
mod adam;
#[cfg(test)]
mod address;
#[cfg(test)]
mod batch;
mod bindless;
mod buffer;
#[cfg(any(feature = "cpu", feature = "cuda"))]
#[cfg(test)]
mod buffer_resources;
mod call;
#[cfg(test)]
mod cooperative;
#[cfg(feature = "cpu")]
#[cfg(test)]
mod cpu;
#[cfg(feature = "cuda")]
#[cfg(test)]
mod cuda;
#[cfg(test)]
mod function;
#[cfg(test)]
mod gradient;
#[cfg(test)]
mod link;
#[cfg(test)]
mod load;
#[cfg(all(
    feature = "neural",
    any(not(target_os = "windows"), feature = "cpu", feature = "cuda")
))]
#[cfg(test)]
mod neural;
mod precompiled;
#[cfg(test)]
mod ray_tracing;
mod render;
mod sample;
mod texture;
#[cfg(test)]
mod texture_shapes;

#[test]
fn default_device_reports_its_adapter() {
    let device = device_on(AdapterSelection::Default);
    let name = device.adapter_name();
    assert_ne!(name, "");
    #[cfg(feature = "unstable-wgpu-30")]
    assert_eq!(name, slango::wgpu_30::device(&device).adapter_info().name);
    assert_eq!(device.clone().adapter_name(), name);
}

#[test]
fn a_device_equals_its_clones_and_no_other_device_on_its_adapter() {
    let hash = |device: &Device| BuildHasherDefault::<DefaultHasher>::default().hash_one(device);
    let device = device_on(AdapterSelection::Default);
    let clone = device.clone();
    assert_eq!(device, clone);
    assert_eq!(hash(&device), hash(&clone));
    assert_ne!(device, device_on(AdapterSelection::Default));
}

#[cfg(feature = "unstable-wgpu-30")]
#[test]
fn default_device_has_the_immediates_and_the_buffer_limits_of_its_adapter() {
    assert_limits_follow_the_adapter(&device_on(AdapterSelection::Default));
}

#[cfg(all(feature = "unstable-wgpu-30", not(target_os = "macos")))]
#[test]
fn software_selection_creates_a_device_on_a_software_adapter() {
    let device = device_on(AdapterSelection::Software);
    let info = slango::wgpu_30::device(&device).adapter_info();
    assert_eq!(info.device_type, wgpu::DeviceType::Cpu);
    assert_limits_follow_the_adapter(&device);
}

#[cfg(feature = "wgpu")]
#[test]
fn name_selection_creates_a_device_on_the_named_adapter() {
    let default_name = device_on(AdapterSelection::Default)
        .adapter_name()
        .to_owned();
    let names: Vec<String> =
        pollster::block_on(instance().enumerate_adapters(wgpu::Backends::PRIMARY))
            .iter()
            .map(|adapter| adapter.get_info().name)
            .collect();
    let first_containing = |text: &str| {
        names
            .iter()
            .find(|name| name.contains(text))
            .cloned()
            .expect("an adapter whose name contains the text")
    };
    let name = names
        .iter()
        .find(|name| first_containing(name) != default_name)
        .unwrap_or(&default_name)
        .clone();
    println!("slango gpu test selects by name: {name}, default adapter: {default_name}");
    let device = device_on(AdapterSelection::Name(name.clone()));
    assert_eq!(device.adapter_name(), first_containing(&name));
}

#[test]
fn name_selection_without_a_matching_adapter_is_no_adapter() {
    let options = DeviceOptions::default().with_adapter(AdapterSelection::Name(
        "no adapter has this name".to_owned(),
    ));
    let error = Device::new(&options).expect_err("no adapter has the name");
    assert_eq!(error.kind(), ErrorKind::NoAdapter);
    let text = error.to_string();
    assert!(
        text.starts_with(
            "cannot find a GPU adapter: no adapter has a name that contains `no adapter has this name`, and the adapters of the device type `Platform` are `"
        ),
        "{text}"
    );
    for name in Device::adapter_names(DeviceType::Platform).expect("the adapters") {
        assert!(text.contains(&format!("`{name}`")), "{text}");
    }
}

#[test]
fn the_adapter_names_hold_that_of_the_default_adapter() {
    let names = Device::adapter_names(DeviceType::Platform).expect("the adapters");
    let device = device_on(AdapterSelection::Default);
    assert!(
        names.iter().any(|name| name == device.adapter_name()),
        "{names:?}"
    );
}

#[cfg(feature = "rhi")]
#[expect(
    clippy::expect_used,
    reason = "the helper fails the test when slang-rhi cannot list the adapters"
)]
fn rhi_adapters() -> Vec<slang_rhi::Adapter> {
    let device_type = if cfg!(target_os = "windows") {
        slang_rhi::DeviceType::D3d12
    } else {
        slang_rhi::DeviceType::Vulkan
    };
    slang_rhi::adapters(device_type).expect("the adapters of slang-rhi")
}

#[cfg(feature = "rhi")]
#[test]
fn software_selection_creates_a_device_on_a_software_adapter() {
    let software: Vec<String> = rhi_adapters()
        .iter()
        .filter(|adapter| adapter.adapter_type() == slang_rhi::AdapterType::Software)
        .map(|adapter| adapter.name().to_owned())
        .collect();
    let device = device_on(AdapterSelection::Software);
    assert_eq!(
        Some(device.adapter_name()),
        software.first().map(String::as_str)
    );
}

#[cfg(feature = "rhi")]
#[test]
fn name_selection_creates_a_device_on_the_named_adapter() {
    let names: Vec<String> = rhi_adapters()
        .iter()
        .map(|adapter| adapter.name().to_owned())
        .collect();
    let name = names.last().expect("an adapter").clone();
    let first_containing = names
        .iter()
        .find(|other| other.contains(name.as_str()))
        .expect("an adapter whose name contains the name")
        .clone();
    println!("slango gpu test selects by name: {name}");
    let device = device_on(AdapterSelection::Name(name));
    assert_eq!(device.adapter_name(), first_containing);
}

#[cfg(feature = "unstable-wgpu-30")]
#[test]
fn device_from_wgpu_objects_uses_them() {
    let adapter =
        pollster::block_on(instance().request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("an adapter");
    let (wgpu_device, wgpu_queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("a device without optional features");
    let device = slango::wgpu_30::from_device_and_queue(wgpu_device.clone(), wgpu_queue.clone());
    assert_eq!(slango::wgpu_30::device(&device), &wgpu_device);
    assert_eq!(slango::wgpu_30::queue(&device), &wgpu_queue);
    assert_eq!(device.adapter_name(), adapter.get_info().name);
    assert!(
        !slango::wgpu_30::device(&device)
            .features()
            .contains(wgpu::Features::IMMEDIATES)
    );
    assert_ne!(
        device,
        slango::wgpu_30::from_device_and_queue(wgpu_device, wgpu_queue),
        "a second device on the same wgpu device has an identity of its own"
    );
}

#[cfg(all(feature = "neural", target_os = "windows"))]
#[test]
fn a_device_of_direct3d_12_refuses_the_option() {
    let options = DeviceOptions::default().with_neural(true);
    let error = Device::new(&options).expect_err("Direct3D 12 runs no layer");
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    let text = error.to_string();
    assert!(
        text.contains("`neural`") && text.contains("Direct3D 12"),
        "{text}"
    );
}
