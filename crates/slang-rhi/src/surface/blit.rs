use slang_compiler::Component;

use crate::command::CommandEncoder;
use crate::compile_session::CompileSessionDesc;
use crate::device::Device;
use crate::error::{Error, Operation, Result};
use crate::render_pass::{ColourLoadOp, RenderPassDesc};
use crate::render_pipeline::{RenderPipeline, RenderPipelineDesc};
use crate::sampler::{Sampler, SamplerDesc, TextureFilteringMode};
use crate::texture::{Format, Texture};

const SOURCE: &str = r#"
Texture2D<float4> source;
SamplerState filtering;

struct Corner
{
    float4 position : SV_Position;
    float2 place : TEXCOORD0;
};

[shader("vertex")]
Corner vertex_main(uint index : SV_VertexID)
{
    float2 place = float2(float((index << 1) & 2), float(index & 2));
    Corner corner;
    corner.position = float4(place * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    corner.place = place;
    return corner;
}

float3 encoded(float3 colour)
{
    float3 bounded = saturate(colour);
    float3 low = bounded * 12.92;
    float3 high = 1.055 * pow(bounded, 1.0 / 2.4) - 0.055;
    return select(bounded <= 0.0031308, low, high);
}

[shader("fragment")]
float4 linear_main(Corner corner) : SV_Target
{
    return float4(source.SampleLevel(filtering, corner.place, 0.0).rgb, 1.0);
}

[shader("fragment")]
float4 encoded_main(Corner corner) : SV_Target
{
    return float4(encoded(source.SampleLevel(filtering, corner.place, 0.0).rgb), 1.0);
}
"#;

/// The draw that covers a whole colour target with a texture.
///
/// The texture is scaled with a linear filter to the size of the target, and
/// alpha is 1 everywhere. The colours of the texture are linear values: the
/// device encodes them for a target of an sRGB format, and the shader for a
/// target of any other format.
#[derive(Debug)]
pub(super) struct Blit {
    pipeline: RenderPipeline,
    sampler: Sampler,
    format: Format,
}

impl Blit {
    /// Creates the draw into targets of the format `format`.
    ///
    /// The shader compiles in a session of its own, so its module does not
    /// share a name space with the modules of the program.
    pub(super) fn new(device: &Device, format: Format) -> Result<Self> {
        let slang = |error| Error::slang(Operation::ConfigureSurface, error);
        let fragment = match format {
            Format::Rgba8UnormSrgb | Format::Bgra8UnormSrgb => "linear_main",
            Format::Rgba8Unorm | Format::Bgra8Unorm | Format::D32Float => "encoded_main",
        };
        let compile = device.create_slang_session(&CompileSessionDesc::new())?;
        let session = compile.session();
        let module = session
            .load_module_from_source("surface-blit", "surface-blit.slang", SOURCE)
            .map_err(slang)?
            .into_value();
        let vertex = module.entry_point("vertex_main").map_err(slang)?;
        let fragment = module.entry_point(fragment).map_err(slang)?;
        let linked = session
            .compose(&[
                Component::Module(&module),
                Component::EntryPoint(&vertex),
                Component::EntryPoint(&fragment),
            ])
            .map_err(slang)?
            .into_value()
            .link()
            .map_err(slang)?
            .into_value();
        let program = compile.create_shader_program(&linked)?;
        let pipeline = device.create_render_pipeline(&program, &RenderPipelineDesc::new(format))?;
        let sampler = device.create_sampler(
            &SamplerDesc::new()
                .with_min_filter(TextureFilteringMode::Linear)
                .with_mag_filter(TextureFilteringMode::Linear),
        )?;
        Ok(Self {
            pipeline,
            sampler,
            format,
        })
    }

    pub(super) fn format(&self) -> Format {
        self.format
    }

    /// Records the draw of `source` over the whole of `target`.
    pub(super) fn record(
        &self,
        encoder: &mut CommandEncoder,
        source: &Texture,
        target: &Texture,
    ) -> Result<()> {
        let desc = RenderPassDesc::colour(target, ColourLoadOp::Clear([0.0, 0.0, 0.0, 1.0]));
        encoder.render_pass(&desc, |pass| {
            pass.bind_pipeline(&self.pipeline, |root| {
                let offset = root.offset_of("source")?;
                root.set_texture(offset, source)?;
                let offset = root.offset_of("filtering")?;
                root.set_sampler(offset, &self.sampler)
            })?;
            pass.draw(3, 1)
        })
    }
}

#[cfg(test)]
mod tests {
    mod gpu {
        use slang_compiler::GlobalSession;

        use crate::device::{Device, DeviceDesc};
        use crate::surface::blit::Blit;
        use crate::texture::{Format, TextureDesc, TextureUsage};

        fn device() -> Device {
            Device::new(&DeviceDesc::new(
                GlobalSession::new().expect("Slang creates a global session"),
            ))
            .expect("slang-rhi opens a device")
        }

        /// Draws a texture of `size` texels with the bytes `texels` over a
        /// target of `target_size` texels and returns the bytes of the target.
        fn draw(
            device: &Device,
            (format, size, texels): (Format, [u32; 2], &[u8]),
            (target_format, target_size): (Format, [u32; 2]),
        ) -> Vec<u8> {
            let source = device
                .create_texture(
                    &TextureDesc::new(size, format, TextureUsage::SHADER_RESOURCE),
                    Some(texels),
                )
                .expect("the source");
            let target = device
                .create_texture(
                    &TextureDesc::new(
                        target_size,
                        target_format,
                        TextureUsage::RENDER_TARGET | TextureUsage::COPY_SOURCE,
                    ),
                    None,
                )
                .expect("the target");
            let blit = Blit::new(device, target_format).expect("the draw is created");
            assert_eq!(blit.format(), target_format);
            let queue = device.queue().expect("the queue");
            let mut encoder = queue.create_command_encoder().expect("an encoder");
            blit.record(&mut encoder, &source, &target)
                .expect("the draw records");
            queue
                .submit([encoder.finish().expect("the encoder finishes")])
                .expect("the queue receives the draw");
            let [width, height] = target_size;
            let mut out = vec![0_u8; width as usize * height as usize * 4];
            device
                .read_texture(&target, &mut out)
                .expect("the target is read");
            out
        }

        fn assert_close(actual: &[u8], expected: &[u8], tolerance: u8) {
            assert_eq!(actual.len(), expected.len());
            assert!(
                actual
                    .iter()
                    .zip(expected)
                    .all(|(actual, expected)| actual.abs_diff(*expected) <= tolerance),
                "{actual:?} differs from {expected:?} by more than {tolerance}"
            );
        }

        /// Six texels in two rows of three, whose alpha the draw ignores.
        const PICTURE: [u8; 24] = [
            255, 0, 0, 255, 0, 255, 0, 0, 0, 0, 255, 128, 10, 60, 200, 255, 128, 128, 128, 7, 255,
            255, 255, 255,
        ];

        fn opaque(texels: &[u8]) -> Vec<u8> {
            texels
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|[red, green, blue, _]| [*red, *green, *blue, 255])
                .collect()
        }

        #[test]
        fn a_texture_of_srgb_keeps_its_bytes_in_a_target_of_either_kind_of_the_same_size() {
            let device = device();
            let source = (Format::Rgba8UnormSrgb, [3, 2], &PICTURE[..]);
            for format in [Format::Rgba8UnormSrgb, Format::Rgba8Unorm] {
                assert_close(
                    &draw(&device, source, (format, [3, 2])),
                    &opaque(&PICTURE),
                    1,
                );
            }
            let swapped: Vec<u8> = opaque(&PICTURE)
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|[red, green, blue, alpha]| [*blue, *green, *red, *alpha])
                .collect();
            for format in [Format::Bgra8UnormSrgb, Format::Bgra8Unorm] {
                assert_close(&draw(&device, source, (format, [3, 2])), &swapped, 1);
            }
        }

        #[test]
        fn linear_values_are_encoded_for_a_target_of_either_kind() {
            let device = device();
            let texels = [0, 1, 51, 255, 64, 128, 255, 255];
            let expected = [0, 13, 124, 255, 137, 188, 255, 255];
            for format in [Format::Rgba8UnormSrgb, Format::Rgba8Unorm] {
                assert_close(
                    &draw(
                        &device,
                        (Format::Rgba8Unorm, [2, 1], &texels),
                        (format, [2, 1]),
                    ),
                    &expected,
                    1,
                );
            }
        }

        #[test]
        fn a_texture_of_another_size_is_stretched_with_a_linear_filter_in_linear_values() {
            let device = device();
            let black_and_white = [0, 0, 0, 255, 255, 255, 255, 255];
            let grey = |value: u8| [value, value, value, 255];
            let expected = [grey(0), grey(137), grey(225), grey(255)].concat();
            for format in [Format::Rgba8UnormSrgb, Format::Rgba8Unorm] {
                assert_close(
                    &draw(
                        &device,
                        (Format::Rgba8UnormSrgb, [2, 1], &black_and_white),
                        (format, [4, 1]),
                    ),
                    &expected,
                    2,
                );
            }
        }

        #[test]
        fn a_larger_texture_covers_a_smaller_target_whole() {
            let device = device();
            let quarters: Vec<u8> = (0..64)
                .flat_map(|index: u32| {
                    let right = index % 8 >= 4;
                    let bottom = index / 8 >= 4;
                    [
                        if right { 255 } else { 0 },
                        if bottom { 255 } else { 0 },
                        0,
                        255,
                    ]
                })
                .collect();
            let expected = [
                0, 0, 0, 255, 255, 0, 0, 255, 0, 255, 0, 255, 255, 255, 0, 255,
            ];
            assert_eq!(
                draw(
                    &device,
                    (Format::Rgba8UnormSrgb, [8, 8], &quarters),
                    (Format::Rgba8UnormSrgb, [2, 2])
                ),
                expected
            );
        }
    }
}
