use slango::{
    Batch, Buffer, Call, ColourFormat, CompareFunction, Device, DispatchArguments, Draw,
    DrawArguments, ErrorKind, FilterMode, FormatSupport, RayTracingPipeline, RenderPipeline,
    RenderPipelineOptions, Result, Sampler, SamplerOptions, Texture, TextureFormat, TextureOptions,
};

use super::indirect::promise;
use super::{POISONED, STEP, advance, assert_finishes, assert_refused, device};
use crate::common::{
    BLUE, FLAT, RED, RayTracingFeature, Triangles, buffer, kernel, load, ray_tracing_device,
    render_pipeline, sampler,
};
use crate::gpu::ray_tracing::pipeline::SAMPLE;
use crate::gpu::texture_shapes::{HDR, SHADE, half, hdr, levelled, offers};

/// A kernel that writes a texel that names its place to each of 2 by 2 texels.
const PAINT: &str = r#"
RWTexture2D<float4> target;
uniform float base;

[shader("compute")]
[numthreads(1, 1, 1)]
void paint(uint3 id : SV_DispatchThreadID)
{
    target[id.xy] = float4(base + float(id.x), float(id.y), 0.0, 1.0);
}
"#;

/// A kernel that samples each of 2 by 2 texels.
const LOOK: &str = r#"
Texture2D<float4> image;
SamplerState pick;
RWStructuredBuffer<float4> output;

[shader("compute")]
[numthreads(1, 1, 1)]
void look(uint3 id : SV_DispatchThreadID)
{
    output[id.y * 2 + id.x] = image.SampleLevel(pick, (float2(id.xy) + 0.5) / 2.0, 0.0);
}
"#;

/// A pipeline that samples each of 2 by 2 texels into the same place of its
/// target.
const COVER: &str = r#"
Texture2D<float4> image;
SamplerState pick;

[shader("vertex")]
float4 vsMain(float2 position : POSITION) : SV_Position { return float4(position, 0.0, 1.0); }

[shader("fragment")]
float4 fsMain(float4 position : SV_Position) : SV_Target
{
    return image.SampleLevel(pick, position.xy / 2.0, 0.0);
}
"#;

/// A pipeline whose fragments read one texture and write another one.
const STAMP: &str = r#"
Texture2D<float4> source;
RWTexture2D<float4> written;

[shader("vertex")]
float4 vsMain(float2 position : POSITION) : SV_Position { return float4(position, 0.0, 1.0); }

[shader("fragment")]
float4 fsMain(float4 position : SV_Position) : SV_Target
{
    let texel = source.Load(int3(int2(position.xy), 0));
    written[uint2(position.xy)] = texel;
    return texel;
}
"#;

/// A kernel that copies the texel at the origin.
const COPY: &str = r#"
Texture2D<float4> source;
RWTexture2D<float4> target;

[shader("compute")]
[numthreads(1, 1, 1)]
void copy() { target[uint2(0, 0)] = source.Load(int3(0, 0, 0)); }
"#;

/// The corners of one triangle that covers a whole target.
const EVERYTHING: [[f32; 2]; 3] = [[-1.0, -1.0], [3.0, -1.0], [-1.0, 3.0]];

/// Where the commands of a test get their counts.
#[derive(Clone, Copy, Debug)]
enum Form {
    Recorded,
    Indirect,
}

const FORMS: [Form; 2] = [Form::Recorded, Form::Indirect];

/// Adds commands of one form to a batch: dispatches of 2 by 2 thread groups,
/// and draws of one triangle.
struct Recorder {
    form: Form,
    groups: Buffer<DispatchArguments>,
    triangle: Buffer<DrawArguments>,
}

impl Recorder {
    fn new(device: &Device, form: Form) -> Self {
        let groups = DispatchArguments {
            thread_groups: [2, 2, 1],
        };
        let triangle = DrawArguments {
            vertex_count_per_instance: 3,
            instance_count: 1,
            ..DrawArguments::default()
        };
        Self {
            form,
            groups: buffer(device, &[groups]),
            triangle: buffer(device, &[triangle]),
        }
    }

    fn call(&self, batch: &mut Batch, call: &Call<'_>) -> Result<()> {
        match self.form {
            Form::Recorded => call.record_groups(batch, [2, 2, 1]),
            Form::Indirect => call.record_indirect(batch, &self.groups, 0, promise()),
        }
    }

    fn draw(&self, batch: &mut Batch, draw: &Draw<'_>) -> Result<()> {
        match self.form {
            Form::Recorded => draw.record(batch, 3),
            Form::Indirect => draw.record_indirect(batch, &self.triangle, 0, promise()),
        }
    }
}

/// Returns the texels that the kernel of [`PAINT`] writes with `base`.
fn painted(base: u8) -> [[f32; 4]; 4] {
    let base = f32::from(base);
    [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]].map(|[x, y]| [base + x, y, 0.0, 1.0])
}

/// Returns the texels of [`painted`] as the bits of the format [`HDR`].
fn painted_bits(base: u16) -> [[u16; 4]; 4] {
    [[0, 0], [1, 0], [0, 1], [1, 1]].map(|[x, y]| [half(base + x), half(y), 0, half(1)])
}

fn hdr_pipeline(device: &Device, source: &str) -> RenderPipeline {
    let options = RenderPipelineOptions::default().with_colour_format(ColourFormat::Rgba16Float);
    render_pipeline(device, source, &options)
}

/// Returns a texture of 2 by 2 zeros that a shader can write.
fn canvas(device: &Device) -> Result<Texture> {
    Texture::new(device, &TextureOptions::new_2d([2, 2], HDR).with_storage())
}

/// Returns a draw with a pipeline of [`COVER`] of `image` into `target`.
fn covering<'a>(
    pipeline: &'a RenderPipeline,
    positions: &'a Buffer<[f32; 2]>,
    [image, target]: [&'a Texture; 2],
    pick: &'a Sampler,
) -> Draw<'a> {
    let mut draw = pipeline.draw();
    draw.vertex("position", positions)
        .texture("image", image)
        .sampler("pick", pick)
        .target(target);
    draw
}

#[test]
fn a_call_samples_what_the_command_before_it_wrote_to_the_texture() -> Result<()> {
    let device = device();
    let (paint, look) = (
        kernel(&device, PAINT, "paint"),
        kernel(&device, LOOK, "look"),
    );
    let pick = sampler(&device, FilterMode::Nearest);
    for form in FORMS {
        let recorder = Recorder::new(&device, form);
        let image = canvas(&device)?;
        let outputs = [
            Buffer::<[f32; 4]>::zeroed(&device, 4)?,
            Buffer::zeroed(&device, 4)?,
        ];
        let mut batch = device.batch()?;
        for (base, output) in [10.0_f32, 20.0].into_iter().zip(&outputs) {
            let mut write = paint.call();
            write.set("base", base).texture("target", &image);
            recorder.call(&mut batch, &write)?;
            let mut sample = look.call();
            sample
                .texture("image", &image)
                .sampler("pick", &pick)
                .bind("output", output);
            recorder.call(&mut batch, &sample)?;
        }
        batch.submit()?;
        assert_eq!(outputs[0].read()?, painted(10), "{form:?}: the first");
        assert_eq!(outputs[1].read()?, painted(20), "{form:?}: the second");
    }
    Ok(())
}

#[test]
fn a_draw_samples_what_the_command_before_it_wrote_to_the_texture() -> Result<()> {
    let device = device();
    let paint = kernel(&device, PAINT, "paint");
    let pipeline = hdr_pipeline(&device, COVER);
    let positions = buffer(&device, &EVERYTHING);
    let pick = sampler(&device, FilterMode::Nearest);
    for form in FORMS {
        let recorder = Recorder::new(&device, form);
        let image = canvas(&device)?;
        let targets = [canvas(&device)?, canvas(&device)?];
        let mut batch = device.batch()?;
        for (base, target) in [10.0_f32, 20.0].into_iter().zip(&targets) {
            let mut write = paint.call();
            write.set("base", base).texture("target", &image);
            recorder.call(&mut batch, &write)?;
            let draw = covering(&pipeline, &positions, [&image, target], &pick);
            recorder.draw(&mut batch, &draw)?;
        }
        batch.submit()?;
        for (base, target) in [10, 20].into_iter().zip(&targets) {
            assert_eq!(
                target.read_level::<[u16; 4]>(0, 0)?,
                painted_bits(base),
                "{form:?}: the draw after the texels from {base}"
            );
        }
    }
    Ok(())
}

#[test]
fn a_draw_in_a_batch_fills_one_level_and_leaves_the_others() -> Result<()> {
    let device = device();
    let pipeline = hdr_pipeline(&device, FLAT);
    let corners = [[-1.0, -1.0, 0.0], [3.0, -1.0, 0.0], [-1.0, 3.0, 0.0]];
    let triangle = Triangles::new(&device, &[(corners, RED)]);
    for form in FORMS {
        let recorder = Recorder::new(&device, form);
        let image = levelled(&device)?;
        let level = image.level(1)?;
        let mut draw = pipeline.draw();
        draw.vertex("input.position", &triangle.positions)
            .vertex("input.colour", &triangle.colours)
            .target(&level)
            .clear(BLUE);
        let mut batch = device.batch()?;
        recorder.draw(&mut batch, &draw)?;
        batch.submit()?;
        let read = |level| image.read_level::<[u16; 4]>(level, 0);
        let drawn = [half(1), 0, 0, half(1)];
        assert_eq!(read(0)?, [hdr(10); 16], "{form:?}: the level before");
        assert_eq!(read(1)?, [drawn; 4], "{form:?}: the target");
        assert_eq!(read(2)?, [hdr(30)], "{form:?}: the level after");
    }
    Ok(())
}

#[test]
fn a_batch_keeps_the_textures_whose_handles_are_dropped() -> Result<()> {
    let device = device();
    for form in FORMS {
        let recorder = Recorder::new(&device, form);
        let output = Buffer::<[f32; 4]>::zeroed(&device, 4)?;
        let options = TextureOptions::new_2d([4, 4], HDR)
            .with_all_mip_levels()
            .with_storage();
        let mut batch = device.batch()?;
        {
            let (paint, look) = (
                kernel(&device, PAINT, "paint"),
                kernel(&device, LOOK, "look"),
            );
            let pipeline = hdr_pipeline(&device, COVER);
            let positions = buffer(&device, &EVERYTHING);
            let pick = sampler(&device, FilterMode::Nearest);
            let image = Texture::new(&device, &options)?.level(1)?;
            let target = Texture::new(&device, &options)?.level(1)?;
            let mut write = paint.call();
            write.set("base", 30.0_f32).texture("target", &image);
            recorder.call(&mut batch, &write)?;
            let draw = covering(&pipeline, &positions, [&image, &target], &pick);
            recorder.draw(&mut batch, &draw)?;
            let mut sample = look.call();
            sample
                .texture("image", &target)
                .sampler("pick", &pick)
                .bind("output", &output);
            recorder.call(&mut batch, &sample)?;
        }
        let others = [
            Texture::new(&device, &options)?,
            Texture::new(&device, &options)?,
        ];
        batch.submit()?;
        assert_eq!(output.read()?, painted(30), "{form:?}");
        for other in &others {
            let texels = other.read_level::<[u16; 4]>(1, 0)?;
            assert_eq!(texels, [[0; 4]; 4], "{form:?}: a later texture");
        }
    }
    Ok(())
}

/// Asserts that `result` of the case `name` is an error of the kind `kind`
/// whose text holds each of `texts`.
fn assert_case(name: &str, result: Result<()>, kind: ErrorKind, texts: &[&str]) {
    let Err(error) = result else {
        panic!("{name}: the command is recorded");
    };
    let text = error.to_string();
    assert_eq!(error.kind(), kind, "{name}: {text}");
    for part in texts {
        assert!(text.contains(part), "{name}: `{text}` holds `{part}`");
    }
}

/// Records calls that break one rule of a texture or a sampler each, between
/// valid calls whose results it checks.
fn assert_calls_are_refused(form: Form) -> Result<()> {
    let device = device();
    let recorder = Recorder::new(&device, form);
    let [look, copy, shade] = [(LOOK, "look"), (COPY, "copy"), (SHADE, "main")]
        .map(|(source, name)| kernel(&device, source, name));
    let output = Buffer::<[f32; 4]>::zeroed(&device, 4)?;
    let nearest = sampler(&device, FilterMode::Nearest);
    let compares = SamplerOptions::default().with_compare(CompareFunction::Less);
    let nearer = Sampler::new(&device, &compares)?;
    let plain = Texture::new(&device, &TextureOptions::new_2d([2, 2], HDR))?;
    let array = Texture::new(&device, &TextureOptions::new_2d_array([2, 2], 1, HDR))?;
    let options = TextureOptions::new_2d([4, 4], HDR)
        .with_all_mip_levels()
        .with_storage();
    let image = Texture::new(&device, &options)?;
    let level = image.level(1)?;
    let integers = if offers(&device, TextureFormat::R32Uint, FormatSupport::SAMPLED) {
        Some(Texture::zeroed(&device, [2, 2], TextureFormat::R32Uint)?)
    } else {
        None
    };

    let looking = |image| {
        let mut call = look.call();
        call.texture("image", image)
            .sampler("pick", &nearest)
            .bind("output", &output);
        call
    };
    let copying = |source, target| {
        let mut call = copy.call();
        call.texture("source", source).texture("target", target);
        call
    };
    let shading = |smooth, nearer| {
        let mut call = shade.call();
        call.texture("albedo", &plain)
            .texture("shadow", &plain)
            .sampler("smooth", smooth)
            .sampler("nearer", nearer)
            .bind("output", &output);
        call
    };
    let mut cases: Vec<(&str, Call<'_>, &[&str])> = vec![
        (
            "another shape",
            looking(&array),
            &["`image`", "`Texture2DArray`"],
        ),
        (
            "no storage",
            copying(&level, &plain),
            &["`target`", "`TextureOptions::with_storage`"],
        ),
        (
            "several levels to write",
            copying(&plain, &image),
            &["`target`", "3 mip levels"],
        ),
        (
            "a level read and written",
            copying(&image, &level),
            &["the mip level 1", "`source`", "`target`"],
        ),
        (
            "a sampler without a comparison",
            shading(&nearest, &nearest),
            &["`nearer`", "is a `SamplerComparisonState`"],
        ),
        (
            "a sampler with a comparison",
            shading(&nearer, &nearer),
            &["`smooth`", "is a `SamplerState`"],
        ),
        (
            "a comparison without a depth texture",
            shading(&nearest, &nearer),
            &["`nearer`", "compares depths"],
        ),
    ];
    if let Some(integers) = &integers {
        cases.push((
            "another kind of number",
            looking(integers),
            &["`image`", "R32Uint", "`uint`"],
        ));
    }

    let step = kernel(&device, STEP, "advance");
    let data = Buffer::<u32>::zeroed(&device, 4)?;
    let mut expected = 0;
    let mut batch = device.batch()?;
    for (name, call, texts) in &cases {
        let result = recorder.call(&mut batch, call);
        assert_case(name, result, ErrorKind::InvalidArgument, texts);
        advance(&mut batch, &step, &data, 1)?;
        expected = expected * 3 + 1;
    }
    recorder.call(&mut batch, &copying(&plain, &level))?;
    assert_finishes(&batch.submit()?)?;
    assert_eq!(data.read()?, [expected; 4]);
    Ok(())
}

#[test]
fn a_recorded_call_that_breaks_a_rule_of_a_texture_leaves_the_batch_usable() -> Result<()> {
    assert_calls_are_refused(Form::Recorded)
}

#[test]
fn an_indirect_call_that_breaks_a_rule_of_a_texture_leaves_the_batch_usable() -> Result<()> {
    assert_calls_are_refused(Form::Indirect)
}

/// Records draws that break one rule of a texture, a sampler, or a target
/// each, and then a valid draw whose pixels it checks.
fn assert_draws_are_refused(form: Form) -> Result<()> {
    let device = device();
    let recorder = Recorder::new(&device, form);
    let pipeline = hdr_pipeline(&device, COVER);
    let stamp = hdr_pipeline(&device, STAMP);
    let positions = buffer(&device, &EVERYTHING);
    let nearest = sampler(&device, FilterMode::Nearest);
    let compares = SamplerOptions::default().with_compare(CompareFunction::Less);
    let nearer = Sampler::new(&device, &compares)?;
    let target = canvas(&device)?;
    let array = Texture::new(&device, &TextureOptions::new_2d_array([2, 2], 1, HDR))?;
    let options = TextureOptions::new_2d([4, 4], HDR)
        .with_all_mip_levels()
        .with_storage();
    let image = Texture::new(&device, &options)?;
    let level = image.level(1)?;
    let source = levelled(&device)?.level(1)?;

    let covering = |image, target, pick| covering(&pipeline, &positions, [image, target], pick);
    let mut stamping = stamp.draw();
    stamping
        .vertex("position", &positions)
        .texture("source", &image)
        .texture("written", &level)
        .target(&target);
    let cases: [(&str, Draw<'_>, &[&str]); 5] = [
        (
            "another shape",
            covering(&array, &target, &nearest),
            &["`image`", "`Texture2DArray`"],
        ),
        (
            "a sampler with a comparison",
            covering(&source, &target, &nearer),
            &["`pick`", "is a `SamplerState`"],
        ),
        (
            "a level read and written",
            stamping,
            &["the mip level 1", "`source`", "`written`"],
        ),
        (
            "a target of another shape",
            covering(&source, &array, &nearest),
            &["the colour target", "is a `Texture2DArray`"],
        ),
        (
            "a target of several levels",
            covering(&source, &image, &nearest),
            &["the colour target", "3 mip levels", "`Texture::level`"],
        ),
    ];
    let mut batch = device.batch()?;
    for (name, draw, texts) in &cases {
        let result = recorder.draw(&mut batch, draw);
        assert_case(name, result, ErrorKind::InvalidArgument, texts);
    }
    recorder.draw(&mut batch, &covering(&source, &target, &nearest))?;
    assert_finishes(&batch.submit()?)?;
    assert_eq!(target.read_level::<[u16; 4]>(0, 0)?, [hdr(20); 4]);
    Ok(())
}

#[test]
fn a_recorded_draw_that_breaks_a_rule_of_a_texture_leaves_the_batch_usable() -> Result<()> {
    assert_draws_are_refused(Form::Recorded)
}

#[test]
fn an_indirect_draw_that_breaks_a_rule_of_a_texture_leaves_the_batch_usable() -> Result<()> {
    assert_draws_are_refused(Form::Indirect)
}

/// Asserts that `batch`, on which slang-rhi refused a command, takes no other
/// command and is not submitted.
fn assert_poisoned(device: &Device, mut batch: Batch) -> Result<()> {
    let step = kernel(device, STEP, "advance");
    let data = Buffer::<u32>::zeroed(device, 4)?;
    let later = advance(&mut batch, &step, &data, 1);
    assert_refused(later, ErrorKind::Backend, POISONED);
    assert_refused(batch.submit(), ErrorKind::Backend, POISONED);
    Ok(())
}

/// Records a call with a texture of another format than its parameter takes,
/// for a declared format, for one that Slang derives, and for a parameter that
/// the kernel only reads.
fn assert_formats_are_refused(form: Form) -> Result<()> {
    let device = device();
    let recorder = Recorder::new(&device, form);
    let write = "image[id.xy] = 1;";
    let read = "output[0] = image.Load(int3(0, 0, 0));";
    for (declaration, body, wrong, uses) in [
        (
            "[format(\"rgba8\")] RWTexture2D<float4> image;",
            write,
            HDR,
            FormatSupport::STORAGE,
        ),
        (
            "RWTexture2D<uint4> image;",
            write,
            TextureFormat::Rgba8Uint,
            FormatSupport::STORAGE,
        ),
        (
            "Texture2D<uint4> image; RWStructuredBuffer<uint4> output;",
            read,
            TextureFormat::Rgba8Uint,
            FormatSupport::SAMPLED,
        ),
    ] {
        if !offers(&device, wrong, uses) {
            continue;
        }
        let source = format!(
            "{declaration}\n[shader(\"compute\")] [numthreads(1, 1, 1)]\nvoid main(uint3 id : SV_DispatchThreadID) {{ {body} }}"
        );
        let kernel = kernel(&device, &source, "main");
        let options = TextureOptions::new_2d([2, 2], wrong);
        let image = if uses == FormatSupport::STORAGE {
            Texture::new(&device, &options.with_storage())?
        } else {
            Texture::new(&device, &options)?
        };
        let output = Buffer::<[u32; 4]>::zeroed(&device, 1)?;
        let mut call = kernel.call();
        call.texture("image", &image);
        if uses == FormatSupport::SAMPLED {
            call.bind("output", &output);
        }
        let mut batch = device.batch()?;
        let result = recorder.call(&mut batch, &call);
        let format = format!("{wrong:?}");
        let texts = ["`image`", format.as_str(), "[format(\"...\")]"];
        assert_case(declaration, result, ErrorKind::InvalidArgument, &texts);
        assert_poisoned(&device, batch)?;
    }
    Ok(())
}

#[test]
fn a_recorded_call_with_a_texture_of_another_format_is_refused() -> Result<()> {
    assert_formats_are_refused(Form::Recorded)
}

#[test]
fn an_indirect_call_with_a_texture_of_another_format_is_refused() -> Result<()> {
    assert_formats_are_refused(Form::Indirect)
}

/// Draws one level into the next one, which it checks, and then a level into
/// itself.
fn assert_a_level_is_not_drawn_into_itself(form: Form) -> Result<()> {
    let device = device();
    let recorder = Recorder::new(&device, form);
    let pipeline = hdr_pipeline(&device, COVER);
    let positions = buffer(&device, &EVERYTHING);
    let nearest = sampler(&device, FilterMode::Nearest);
    let image = levelled(&device)?;
    let (first, second) = (image.level(0)?, image.level(1)?);
    let mut batch = device.batch()?;
    let draw = covering(&pipeline, &positions, [&first, &second], &nearest);
    recorder.draw(&mut batch, &draw)?;
    batch.submit()?;
    assert_eq!(image.read_level::<[u16; 4]>(1, 0)?, [hdr(10); 4]);

    for source in [&second, &image] {
        let mut batch = device.batch()?;
        let draw = covering(&pipeline, &positions, [source, &second], &nearest);
        assert_case(
            &format!("a source of {} levels", source.mip_levels()),
            recorder.draw(&mut batch, &draw),
            ErrorKind::Backend,
            &["slang-rhi rejected the draw"],
        );
        assert_poisoned(&device, batch)?;
    }
    Ok(())
}

#[test]
fn a_recorded_draw_samples_another_level_than_its_target_only() -> Result<()> {
    assert_a_level_is_not_drawn_into_itself(Form::Recorded)
}

#[test]
fn an_indirect_draw_samples_another_level_than_its_target_only() -> Result<()> {
    assert_a_level_is_not_drawn_into_itself(Form::Indirect)
}

#[test]
fn a_recorded_trace_that_breaks_a_rule_of_a_texture_leaves_the_batch_usable() -> Result<()> {
    let Some(device) = ray_tracing_device(
        "a_recorded_trace_that_breaks_a_rule_of_a_texture",
        &[RayTracingFeature::Pipelines],
    ) else {
        return Ok(());
    };
    let pipeline = RayTracingPipeline::builder(&load(&device, SAMPLE))
        .ray_generation("sampleImage")
        .max_payload_size(4)
        .max_attribute_size(8)
        .build()?;
    let array = Texture::new(&device, &TextureOptions::new_2d_array([2, 1], 1, HDR))?;
    let options = TextureOptions::new_2d([2, 1], HDR);
    let image = Texture::from_data(&device, &options, &[hdr(4), hdr(6)])?;
    let nearest = sampler(&device, FilterMode::Nearest);
    let output = Buffer::<[f32; 4]>::zeroed(&device, 2)?;
    let mut trace = pipeline.trace("sampleImage");
    trace
        .texture("image", &array)
        .sampler("nearest", &nearest)
        .bind("output", &output);
    let mut batch = device.batch()?;
    assert_case(
        "another shape",
        trace.record(&mut batch, [2, 1, 1]),
        ErrorKind::InvalidArgument,
        &["`image`", "`Texture2DArray`"],
    );
    trace
        .texture("image", &image)
        .record(&mut batch, [2, 1, 1])?;
    batch.submit()?;
    assert_eq!(output.read()?, [[4.0, 5.0, 0.0, 1.0], [6.0, 7.0, 0.0, 1.0]]);
    Ok(())
}
