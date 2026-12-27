use std::cell::{OnceCell, RefCell};
use std::sync::Arc;

use super::{ColourFormat, FormatSupport, Texture, TextureFormat, TextureShape};
use crate::error::{Error, ErrorKind, Result};
use crate::function::get_or_try_init;
use crate::layout::KernelLayout;
use crate::render::PipelineSnapshot;
use crate::{
    Buffer, Device, Draw, FilterMode, Kernel, RenderPipeline, RenderPipelineOptions, Sampler,
    SamplerOptions, backend, call, draw,
};

const GENERATE: &str = "generate the mip levels of a texture";

/// The context of an error of the submission, which holds the work of every
/// level and so has no single level to name.
const SUBMITTED: &str = "the levels after level 0";

/// The name of the vertex entry point of [`DRAWN`].
const COVER: &str = "slango_mips_cover";

/// The name of the fragment entry point of [`DRAWN`] for a texture that is not
/// an array.
const FLAT: &str = "slango_mips_flat";

/// The name of the fragment entry point of [`DRAWN`] for an array.
const LAYERED: &str = "slango_mips_layered";

/// The name of the kernel of [`COMPUTED`].
const VOLUME: &str = "slango_mips_volume";

/// Draws one level of one layer from the level before it. Each fragment
/// samples the level before at its own centre.
const DRAWN: &str = r#"
uniform uint2 size;
uniform uint layer;
Texture2D<float4> flat_source;
Texture2DArray<float4> layered_source;
SamplerState linear_sampler;

[shader("vertex")]
float4 slango_mips_cover(float2 position : POSITION) : SV_Position
{
    return float4(position, 0.0, 1.0);
}

[shader("fragment")]
float4 slango_mips_flat(float4 position : SV_Position) : SV_Target
{
    return flat_source.SampleLevel(linear_sampler, position.xy / float2(size), 0.0);
}

[shader("fragment")]
float4 slango_mips_layered(float4 position : SV_Position) : SV_Target
{
    let coordinates = float3(position.xy / float2(size), float(layer));
    return layered_source.SampleLevel(linear_sampler, coordinates, 0.0);
}
"#;

/// Computes one level of a three-dimensional texture from the level before it.
const COMPUTED: &str = r#"
uniform uint3 size;
Texture3D<float4> source;
RWTexture3D<float4> target;
SamplerState linear_sampler;

[shader("compute")]
[numthreads(4, 4, 4)]
void slango_mips_volume(uint3 id : SV_DispatchThreadID)
{
    if (any(id >= size))
        return;
    let coordinates = (float3(id) + 0.5) / float3(size);
    target[id] = source.SampleLevel(linear_sampler, coordinates, 0.0);
}
"#;

/// The corners of one triangle that covers a whole target.
const TRIANGLE: [[f32; 2]; 3] = [[-1.0, -1.0], [3.0, -1.0], [-1.0, 3.0]];

/// The pipelines, the sampler, and the vertices with which a device generates
/// mip levels, each created when a texture first needs it.
///
/// The cache holds the parts of the backend and no [`Device`], because the
/// device holds the cache.
#[derive(Default)]
pub(crate) struct MipCache {
    drawn: RefCell<Vec<Drawn>>,
    computed: OnceCell<(KernelLayout, backend::Kernel)>,
    linear: OnceCell<backend::Sampler>,
    /// The buffer of [`TRIANGLE`].
    triangle: OnceCell<backend::Buffer>,
}

/// A pipeline that draws into one format, from a texture that is an array or
/// not.
struct Drawn {
    format: ColourFormat,
    layered: bool,
    snapshot: Arc<PipelineSnapshot>,
    inner: backend::RenderPipeline,
}

impl MipCache {
    fn pipeline(
        &self,
        device: &Device,
        format: ColourFormat,
        layered: bool,
    ) -> Result<RenderPipeline> {
        let cached = self
            .drawn
            .borrow()
            .iter()
            .find(|drawn| drawn.format == format && drawn.layered == layered)
            .map(|drawn| {
                RenderPipeline::from_parts(device, Arc::clone(&drawn.snapshot), drawn.inner.clone())
            });
        if let Some(pipeline) = cached {
            return Ok(pipeline);
        }
        let module = device.load_own_module("slango_mips_drawn", DRAWN)?;
        let fragment = if layered { LAYERED } else { FLAT };
        let options = RenderPipelineOptions::default().with_colour_format(format);
        let pipeline = RenderPipeline::new(&module, COVER, fragment, &options)?;
        self.drawn.borrow_mut().push(Drawn {
            format,
            layered,
            snapshot: Arc::clone(&pipeline.snapshot),
            inner: pipeline.inner.clone(),
        });
        Ok(pipeline)
    }

    fn kernel(&self, device: &Device) -> Result<Kernel> {
        let (layout, inner) = get_or_try_init(&self.computed, || {
            let module = device.load_own_module("slango_mips_computed", COMPUTED)?;
            let kernel = module.kernel(VOLUME)?;
            Ok((KernelLayout::clone(&kernel.layout), kernel.inner.clone()))
        })?;
        Ok(Kernel::from_backend(device, layout.clone(), inner.clone()))
    }

    fn sampler(&self, device: &Device) -> Result<Sampler> {
        let options = SamplerOptions::default().with_filter(FilterMode::Linear);
        let inner = get_or_try_init(&self.linear, || {
            Ok(Sampler::new(device, &options)?.backend().clone())
        })?;
        Ok(Sampler::from_backend(device, inner.clone(), options))
    }

    fn triangle(&self, device: &Device) -> Result<Buffer<[f32; 2]>> {
        let inner = get_or_try_init(&self.triangle, || {
            Ok(Buffer::from_slice(device, &TRIANGLE)?.backend().clone())
        })?;
        Buffer::from_backend(device, inner.clone(), TRIANGLE.len())
    }
}

impl Texture {
    /// Computes every mip level after level 0, each from the level before it.
    ///
    /// Each texel is the level before, sampled with a linear filter at the
    /// centre of the texel. Where every extent of the level before is even, it
    /// is the mean of the 4 texels that it covers, or of 8 in a
    /// three-dimensional texture. Along an odd extent, the filter weights the
    /// two nearest texels by their distance and leaves out the others that the
    /// texel covers. A program that needs another filter writes its levels with
    /// [`Texture::write_level`]. The levels of a format in the sRGB encoding
    /// are the means of the linear values.
    ///
    /// The method submits work to the GPU and returns without waiting for it.
    /// The device keeps the compiled shaders and the other objects that every
    /// call needs. For two-dimensional textures and arrays of them, the first
    /// call for each format compiles a shader, once for the textures and once for
    /// the arrays. For three-dimensional textures, only the first call compiles
    /// one, which serves every format. A texture of one mip level needs
    /// no work, so the call succeeds for every shape and format.
    ///
    /// # Examples
    ///
    /// This example computes the mip levels of an image of 2 by 2 pixels, whose
    /// two rows hold the same two colours. It needs a GPU driver or a software
    /// driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, Texture, TextureFormat, TextureOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let options =
    ///     TextureOptions::new_2d([2, 2], TextureFormat::Rgba8Unorm).with_all_mip_levels();
    /// let pixels = [[0_u8, 0, 0, 255], [100, 0, 0, 255], [0, 0, 0, 255], [100, 0, 0, 255]];
    /// let image = Texture::from_data(&device, &options, &pixels)?;
    /// image.generate_mip_levels()?;
    /// assert_eq!(image.read_level::<[u8; 4]>(1, 0)?, [[50, 0, 0, 255]]);
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of these kinds for a texture of several mip levels:
    ///
    /// - [`ErrorKind::Unsupported`] for a cube or an array of cubes, for a
    ///   three-dimensional texture without [`TextureOptions::with_storage`],
    ///   for a format whose texels the device cannot filter, such as every
    ///   format of integers, or, for a two-dimensional texture or an array of
    ///   them, that the device cannot draw into, and for every texture on a
    ///   device that generates no mip levels.
    /// - [`ErrorKind::Backend`] when the backend reports an error while it
    ///   prepares or submits the work, which is one submission for all levels.
    ///
    /// # Platform support
    ///
    /// A device of the type `DeviceType::Cuda` generates no mip levels, because
    /// it offers no render pipelines and no texture that a kernel writes. Write
    /// the levels with [`Texture::write_level`] there.
    ///
    /// [`TextureOptions::with_storage`]: crate::TextureOptions::with_storage
    pub fn generate_mip_levels(&self) -> Result<()> {
        if self.mip_levels() == 1 {
            return Ok(());
        }
        let backend = self.device.backend();
        backend.check_mip_generation(GENERATE)?;
        let support = backend.format_support(GENERATE, self.format())?;
        let drawn = target(
            self.shape(),
            self.format(),
            self.inner.has_storage(),
            support,
        )
        .map_err(|reason| Error::new(ErrorKind::Unsupported, GENERATE).with_detail(reason))?;
        let sampler = self
            .device
            .mip_cache()
            .sampler(&self.device)
            .map_err(failed("the sampler of the filter"))?;
        match drawn {
            Some(format) => self.draw_levels(format, &sampler),
            None => self.compute_levels(&sampler),
        }
    }

    /// Draws every layer of every level after level 0.
    fn draw_levels(&self, format: ColourFormat, sampler: &Sampler) -> Result<()> {
        let layered = self.shape() == TextureShape::D2Array;
        let cache = self.device.mip_cache();
        let pipeline = cache
            .pipeline(&self.device, format, layered)
            .map_err(failed(format!("the pipeline for the format {format:?}")))?;
        let triangle = cache
            .triangle(&self.device)
            .map_err(failed("the vertices of the triangle"))?;
        let mut passes = Vec::new();
        for level in 1..self.mip_levels() {
            let source = self.generated_level(level - 1)?;
            for layer in 0..self.layers() {
                let target = self
                    .target(level, layer)
                    .map_err(failed(format!("the level {level} of the layer {layer}")))?;
                passes.push((source.clone(), layer, target));
            }
        }
        let draws: Vec<Draw<'_>> = passes
            .iter()
            .map(|(source, layer, target)| {
                let mut draw = pipeline.draw();
                draw.set("size", target.size())
                    .set("layer", *layer)
                    .sampler("linear_sampler", sampler)
                    .vertex("position", &triangle)
                    .target(target)
                    .clear([0.0; 4])
                    .texture(
                        if layered {
                            "layered_source"
                        } else {
                            "flat_source"
                        },
                        source,
                    );
                draw
            })
            .collect();
        draw::submit_all(&pipeline, &draws, 3).map_err(failed(SUBMITTED))
    }

    /// Computes every level after level 0 with a kernel.
    fn compute_levels(&self, sampler: &Sampler) -> Result<()> {
        let kernel = self
            .device
            .mip_cache()
            .kernel(&self.device)
            .map_err(failed("the kernel"))?;
        let levels = (0..self.mip_levels())
            .map(|level| self.generated_level(level))
            .collect::<Result<Vec<Self>>>()?;
        let calls: Vec<_> = levels
            .iter()
            .zip(levels.iter().skip(1))
            .map(|(source, target)| {
                let mut call = kernel.call();
                call.set("size", target.extent())
                    .texture("source", source)
                    .texture("target", target)
                    .sampler("linear_sampler", sampler);
                (call, target.extent())
            })
            .collect();
        call::dispatch_all(&kernel, &calls).map_err(failed(SUBMITTED))
    }

    /// Returns the handle to the mip level `level` that a pass or a dispatch
    /// reads or writes.
    fn generated_level(&self, level: u32) -> Result<Self> {
        self.level(level)
            .map_err(failed(format!("the level {level}")))
    }
}

/// Returns the function that reports an error as one of the generation of mip
/// levels, in which `context` failed.
fn failed(context: impl Into<String>) -> impl FnOnce(Error) -> Error {
    move |error| error.during(GENERATE, context.into())
}

/// Returns the format into which draws generate the levels of a texture, or
/// `None` when a kernel computes them, on a device that supports `support` of
/// `format`, or the reason why neither can.
fn target(
    shape: TextureShape,
    format: TextureFormat,
    storage: bool,
    support: FormatSupport,
) -> std::result::Result<Option<ColourFormat>, String> {
    if matches!(shape, TextureShape::Cube | TextureShape::CubeArray) {
        return Err(format!(
            "slango generates no levels of a `{}`",
            shape.slang_name()
        ));
    }
    let colour = ColourFormat::try_from(format)
        .ok()
        .filter(|_| format.is_filterable(support))
        .ok_or_else(|| format!("the device cannot filter the texels of the format {format:?}"))?;
    if shape == TextureShape::D3 {
        return if storage {
            Ok(None)
        } else {
            Err("a `Texture3D` needs `TextureOptions::with_storage`, because a kernel writes its levels".to_owned())
        };
    }
    if format.is_drawable(support) {
        Ok(Some(colour))
    } else {
        Err(format!("the device cannot draw into the format {format:?}"))
    }
}

#[cfg(test)]
mod tests {
    use super::target;
    use crate::{ColourFormat, FormatSupport, TextureFormat, TextureShape};

    #[test]
    fn a_flat_texture_is_drawn_and_a_three_dimensional_one_with_storage_is_computed() {
        let format = TextureFormat::Rgba16Float;
        let all = FormatSupport::all();
        for shape in [TextureShape::D2, TextureShape::D2Array] {
            assert_eq!(
                target(shape, format, false, all),
                Ok(Some(ColourFormat::Rgba16Float))
            );
        }
        assert_eq!(target(TextureShape::D3, format, true, all), Ok(None));
        let universal = TextureFormat::Bgra8UnormSrgb;
        assert_eq!(
            target(TextureShape::D2, universal, false, FormatSupport::empty()),
            Ok(Some(ColourFormat::Bgra8UnormSrgb))
        );
    }

    #[test]
    fn each_texture_whose_levels_nothing_generates_has_a_reason() {
        let format = TextureFormat::Rgba16Float;
        let all = FormatSupport::all();
        for (shape, format, storage, support, reason) in [
            (TextureShape::Cube, format, true, all, "a `TextureCube`"),
            (
                TextureShape::CubeArray,
                format,
                true,
                all,
                "a `TextureCubeArray`",
            ),
            (
                TextureShape::D3,
                format,
                false,
                all,
                "`TextureOptions::with_storage`",
            ),
            (
                TextureShape::D2,
                TextureFormat::R32Uint,
                true,
                all,
                "cannot filter the texels of the format R32Uint",
            ),
            (
                TextureShape::D2,
                format,
                true,
                all.difference(FormatSupport::LINEAR_FILTER),
                "cannot filter the texels of the format Rgba16Float",
            ),
            (
                TextureShape::D2,
                format,
                true,
                all.difference(FormatSupport::RENDER_TARGET),
                "cannot draw into the format Rgba16Float",
            ),
        ] {
            let text = target(shape, format, storage, support).expect_err("nothing generates them");
            assert!(text.contains(reason), "{text}");
        }
    }
}
