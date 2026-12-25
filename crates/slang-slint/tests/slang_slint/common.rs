use slang_slint::View;
use slango::{ColourFormat, Device, DeviceOptions, RenderPipeline, RenderPipelineOptions};

pub(crate) const FILL: &str = r#"
uniform float4 colour;

struct VOut { float4 position : SV_Position; };

[shader("vertex")]
VOut vsMain(uint vertex : SV_VulkanVertexID)
{
    float2 corner = float2(float((vertex << 1) & 2), float(vertex & 2));
    VOut output;
    output.position = float4(corner * 2.0 - 1.0, 0.0, 1.0);
    return output;
}

[shader("fragment")]
float4 fsMain(VOut input) : SV_Target
{
    return colour;
}
"#;

pub(crate) const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
pub(crate) const GREEN: [f32; 4] = [0.0, 1.0, 0.0, 1.0];

pub(crate) fn device() -> Device {
    Device::new(&DeviceOptions::default()).expect("a device on the default adapter")
}

pub(crate) fn pipeline_with(device: &Device, colour_format: ColourFormat) -> RenderPipeline {
    pipeline_of(device, FILL, colour_format)
}

pub(crate) fn pipeline_of(
    device: &Device,
    source: &str,
    colour_format: ColourFormat,
) -> RenderPipeline {
    let options = RenderPipelineOptions::default().with_colour_format(colour_format);
    RenderPipeline::new(
        &device
            .load_module_from_source("fill", source)
            .expect("the module loads"),
        "vsMain",
        "fsMain",
        &options,
    )
    .expect("the render pipeline")
}

pub(crate) fn view(size: [u32; 2]) -> View {
    let device = device();
    let pipeline = pipeline_with(&device, ColourFormat::Rgba8Unorm);
    View::new(device, pipeline, size).expect("the view")
}

pub(crate) fn fill(view: &View, colour: [f32; 4]) {
    view.draw()
        .set("colour", colour)
        .submit(3)
        .expect("the draw");
}

pub(crate) fn assert_filled(view: &View, pixel: [u8; 4]) {
    let [width, height] = view.size();
    let pixels = view.texture().read().expect("the pixels of the view");
    assert_eq!(
        pixels.len(),
        usize::try_from(width * height).expect("a count")
    );
    assert!(
        pixels.iter().all(|read| *read == pixel),
        "expected every pixel to be {pixel:?}, read {pixels:?}"
    );
}

pub(crate) fn wgpu_texture(view: &View) -> slint::wgpu_30::wgpu::Texture {
    slango::wgpu_30::texture(view.texture()).clone()
}
