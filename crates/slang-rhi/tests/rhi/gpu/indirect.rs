//! The tests of indirect dispatches and draws, whose arguments a compute pass
//! writes, and of the argument buffers and textures that the crate refuses.
//!
//! The test of the CPU device calls [`check_refused_on_the_cpu`]. No kernel
//! names its entry point `main`, which slang-rhi does not find on the CPU and
//! on CUDA.

use slang_rhi::{
    Buffer, BufferDesc, BufferUsage, ColourLoadOp, CommandEncoder, CommandQueue, ComparisonFunc,
    ComputePipeline, DepthLoadOp, Device, DispatchArguments, DrawArguments, DrawIndexedArguments,
    ErrorKind, Format, IndirectPromise, Operation, RenderPassDesc, RenderPassEncoder,
    RenderPipeline, RenderPipelineDesc, SamplerDesc, Texture, TextureDesc, TextureUsage,
    TextureViewDesc, VertexFormat, VertexStreamDesc,
};

#[cfg(feature = "cuda")]
use crate::common::cuda_device;
use crate::common::{
    bytes, float_buffer, link_all, open, options, pipeline_entry, read, record_run, set_buffer,
    submit,
};

/// A kernel that copies five words into the argument buffer, after its first
/// word.
const WRITE: &str = r#"
RWStructuredBuffer<uint> source;
RWStructuredBuffer<uint> arguments;

[shader("compute")]
[numthreads(5, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    arguments[thread.x + 1] = source[thread.x];
}
"#;

/// A kernel that adds 1 to the cell of each thread in a grid with rows of 4
/// cells.
const MARK: &str = r#"
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(2, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    uint cell = thread.x + 4 * thread.y;
    values[cell] = values[cell] + 1.0;
}
"#;

/// A shader that draws its vertices in red.
const RED: &str = r#"
[shader("vertex")]
float4 vertex_main(float2 position : POSITION) : SV_Position
{
    return float4(position, 0.0, 1.0);
}

[shader("fragment")]
float4 fragment_main() : SV_Target
{
    return float4(1.0, 0.0, 0.0, 1.0);
}
"#;

/// The offset in bytes of the arguments that [`WRITE`] writes.
const OFFSET: u64 = 4;

/// The size in bytes of the buffer that [`WRITE`] writes.
const SIZE: u64 = 24;

/// Promises that the arguments of a command are valid.
#[expect(
    unsafe_code,
    reason = "the constructor of the promise is unsafe, and an indirect command takes nothing else"
)]
fn valid() -> IndirectPromise {
    // SAFETY: each buffer of this module that a command reads holds arguments
    // within the limits of every device, with the first instance 0 and ranges
    // inside the buffers that the pass sets, or the command is refused. No
    // shader of a render pass binds a buffer.
    unsafe { IndirectPromise::new() }
}

/// Creates a buffer of `size` bytes with the use of arguments and the uses
/// `usage`.
fn argument_buffer(device: &Device, size: u64, usage: BufferUsage) -> Buffer {
    device
        .create_buffer(
            &BufferDesc::new(size, BufferUsage::INDIRECT_ARGUMENT | usage).with_element_size(4),
            None,
        )
        .expect("slang-rhi creates the argument buffer")
}

/// Returns the bytes of `arguments`, filled up with zeros to five words.
fn five_words(arguments: &[u8]) -> Vec<u8> {
    let mut words = arguments.to_vec();
    words.resize(20, 0);
    words
}

/// A pipeline of [`WRITE`] with the arguments that it writes and the buffer
/// that receives them.
struct Writer {
    pipeline: ComputePipeline,
    source: Buffer,
    arguments: Buffer,
}

impl Writer {
    fn new(device: &Device, arguments: &[u8]) -> Self {
        let desc = BufferDesc::new(20, BufferUsage::UNORDERED_ACCESS).with_element_size(4);
        Self {
            pipeline: pipeline_entry(device, "write", WRITE, "computeMain"),
            source: device
                .create_buffer(&desc, Some(&five_words(arguments)))
                .expect("slang-rhi creates the source"),
            arguments: argument_buffer(device, SIZE, BufferUsage::UNORDERED_ACCESS),
        }
    }

    /// Records the pass that writes the arguments.
    fn record(&self, encoder: &mut CommandEncoder) {
        record_run(encoder, &self.pipeline, [1, 1, 1], |root| {
            set_buffer(root, "source", &self.source)?;
            set_buffer(root, "arguments", &self.arguments)
        });
    }
}

fn queue(device: &Device) -> CommandQueue {
    device.queue().expect("the device has a queue")
}

/// Records an indirect dispatch of `pipeline`, a pipeline of [`MARK`], on
/// `values`.
fn mark(
    encoder: &mut CommandEncoder,
    pipeline: &ComputePipeline,
    values: &Buffer,
    (arguments, offset): (&Buffer, u64),
) -> slang_rhi::Result<()> {
    encoder.compute_pass(|pass| {
        pass.bind_pipeline(pipeline, |root| set_buffer(root, "values", values))?;
        pass.dispatch_indirect(arguments, offset, valid())
    })
}

/// Runs a pass that writes the arguments of the next one, in one command
/// buffer and in two submissions, and checks which threads ran.
fn check_dispatch(device: &Device) {
    let pipeline = pipeline_entry(device, "mark", MARK, "computeMain");
    let values = float_buffer(device, &[0.0; 16]);
    let queue = queue(device);
    let dispatch = |encoder: &mut CommandEncoder, writer: &Writer| {
        mark(encoder, &pipeline, &values, (&writer.arguments, OFFSET))
            .expect("the dispatch is recorded");
    };

    let writer = Writer::new(
        device,
        &DispatchArguments {
            thread_groups: [1, 3, 1],
        }
        .to_bytes(),
    );
    submit(&queue, |encoder| {
        writer.record(encoder);
        dispatch(encoder, &writer);
    });
    let row = [1.0, 1.0, 0.0, 0.0];
    let none = [0.0; 4];
    assert_eq!(read(device, &values), [row, row, row, none].concat());

    let writer = Writer::new(
        device,
        &DispatchArguments {
            thread_groups: [2, 1, 1],
        }
        .to_bytes(),
    );
    submit(&queue, |encoder| writer.record(encoder));
    submit(&queue, |encoder| dispatch(encoder, &writer));
    let first = [2.0, 2.0, 1.0, 1.0];
    assert_eq!(read(device, &values), [first, row, row, none].concat());
}

/// Checks that an indirect dispatch fails with `Unsupported`.
#[cfg(feature = "cpu")]
pub(super) fn check_refused_on_the_cpu(device: &Device) {
    let pipeline = pipeline_entry(device, "mark", MARK, "computeMain");
    let values = float_buffer(device, &[0.0; 16]);
    let arguments = argument_buffer(device, 12, BufferUsage::empty());
    submit(&queue(device), |encoder| {
        let error = mark(encoder, &pipeline, &values, (&arguments, 0))
            .expect_err("the CPU has no indirect dispatch");
        assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
        assert_eq!(error.operation(), Operation::DispatchIndirect);
    });
    assert_eq!(read(device, &values), [0.0; 16]);
}

fn assert_refused(result: slang_rhi::Result<()>, operation: Operation) {
    let error = result.expect_err("the call is refused");
    assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
    assert_eq!(error.operation(), operation, "{error}");
}

/// Creates the pipeline of [`RED`] with one stream of positions.
fn red_pipeline(device: &Device) -> RenderPipeline {
    let linked = link_all(
        device.slang_session(),
        "red",
        RED,
        &["vertex_main", "fragment_main"],
    );
    let program = device
        .create_shader_program(&linked)
        .expect("slang-rhi creates the shader program");
    let desc =
        RenderPipelineDesc::new(Format::Rgba8Unorm).with_vertex_streams([VertexStreamDesc::new(
            VertexFormat::Rg32Float,
            0,
            "POSITION",
            0,
        )]);
    device
        .create_render_pipeline(&program, &desc)
        .expect("slang-rhi creates the render pipeline")
}

/// Creates a target of 4 by 4 texels.
fn target(device: &Device) -> Texture {
    let usage = TextureUsage::RENDER_TARGET | TextureUsage::COPY_SOURCE;
    device
        .create_texture(&TextureDesc::new([4, 4], Format::Rgba8Unorm, usage), None)
        .expect("slang-rhi creates the target")
}

/// Creates a vertex buffer of two rectangles of six vertices, of which the
/// first covers the upper half of the target and the second the lower half.
fn halves(device: &Device, usage: BufferUsage) -> Buffer {
    let half = |top: f32, bottom: f32| {
        [
            [-1.0, top],
            [-1.0, bottom],
            [1.0, top],
            [1.0, top],
            [-1.0, bottom],
            [1.0, bottom],
        ]
    };
    let positions = [half(1.0, 0.0), half(0.0, -1.0)].concat().concat();
    device
        .create_buffer(
            &BufferDesc::new(96, BufferUsage::VERTEX_BUFFER | usage),
            Some(&bytes(&positions)),
        )
        .expect("slang-rhi creates the vertex buffer")
}

/// Creates an index buffer of `indices`.
fn index_buffer(device: &Device, indices: &[u32], usage: BufferUsage) -> Buffer {
    let data: Vec<u8> = indices
        .iter()
        .flat_map(|index| index.to_ne_bytes())
        .collect();
    let size = u64::try_from(data.len()).expect("the size fits");
    device
        .create_buffer(
            &BufferDesc::new(size, BufferUsage::INDEX_BUFFER | usage),
            Some(&data),
        )
        .expect("slang-rhi creates the index buffer")
}

/// Records a pass that clears `target` to black and binds `pipeline`, in which
/// `f` draws.
fn render(
    encoder: &mut CommandEncoder,
    target: &Texture,
    pipeline: &RenderPipeline,
    f: impl FnOnce(&mut RenderPassEncoder<'_>) -> slang_rhi::Result<()>,
) {
    let desc = RenderPassDesc::colour(target, ColourLoadOp::Clear([0.0, 0.0, 0.0, 1.0]));
    encoder
        .render_pass(&desc, |pass| {
            pass.bind_pipeline(pipeline, |_root| slang_rhi::Result::Ok(()))?;
            f(pass)
        })
        .expect("the pass records");
}

/// Returns whether each row of `target` from the top is red, and fails when a
/// row is neither red nor black.
fn red_rows(device: &Device, target: &Texture) -> [bool; 4] {
    let mut texels = vec![0; 64];
    device
        .read_texture(target, &mut texels)
        .expect("slang-rhi reads the target");
    let red = [255, 0, 0, 255].repeat(4);
    let black = [0, 0, 0, 255].repeat(4);
    [0, 1, 2, 3].map(|row| {
        let row = &texels[row * 16..(row + 1) * 16];
        assert!(row == red || row == black, "{row:?}");
        row == red
    })
}

#[test]
fn a_dispatch_runs_with_the_arguments_that_an_earlier_pass_wrote() {
    let (options, messages) = options(true);
    check_dispatch(&open(&options));
    assert_eq!(messages.errors(), []);
}

#[test]
fn a_draw_takes_its_vertices_and_instances_from_the_arguments_that_a_pass_wrote() {
    let (options, messages) = options(true);
    let device = open(&options);
    let pipeline = red_pipeline(&device);
    let target = target(&device);
    let vertices = halves(&device, BufferUsage::empty());
    for (instance_count, start_vertex_location, expected) in [
        (1, 0, [true, true, false, false]),
        (1, 6, [false, false, true, true]),
        (0, 0, [false; 4]),
    ] {
        let writer = Writer::new(
            &device,
            &DrawArguments {
                vertex_count_per_instance: 6,
                instance_count,
                start_vertex_location,
                start_instance_location: 0,
            }
            .to_bytes(),
        );
        submit(&queue(&device), |encoder| {
            writer.record(encoder);
            render(encoder, &target, &pipeline, |pass| {
                pass.set_vertex_buffers(&[&vertices])?;
                pass.draw_indirect(&writer.arguments, OFFSET, valid())
            });
        });
        assert_eq!(red_rows(&device, &target), expected);
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_indirect_draw_into_one_mip_level_leaves_the_other_level_as_it_was() {
    let (options, messages) = options(true);
    let device = open(&options);
    let pipeline = red_pipeline(&device);
    let vertices = halves(&device, BufferUsage::empty());
    let usage = TextureUsage::RENDER_TARGET | TextureUsage::COPY_SOURCE;
    let desc = TextureDesc::new([8, 8], Format::Rgba8Unorm, usage).with_mip_count(2);
    let (large, small) = ([10, 20, 30, 40].repeat(64), [50, 60, 70, 80].repeat(16));
    let image = device
        .create_texture_with_data(&desc, &[&large, &small])
        .expect("slang-rhi creates the texture");
    let level = image
        .view(&TextureViewDesc::new().with_mips(1..2))
        .expect("the view covers the second level");
    let writer = Writer::new(
        &device,
        &DrawArguments {
            vertex_count_per_instance: 6,
            instance_count: 1,
            ..DrawArguments::default()
        }
        .to_bytes(),
    );
    submit(&queue(&device), |encoder| {
        writer.record(encoder);
        encoder
            .render_pass(
                &RenderPassDesc::colour_view(&level, ColourLoadOp::Load),
                |pass| {
                    pass.bind_pipeline(&pipeline, |_root| slang_rhi::Result::Ok(()))?;
                    pass.set_vertex_buffers(&[&vertices])?;
                    pass.draw_indirect(&writer.arguments, OFFSET, valid())
                },
            )
            .expect("the pass records");
    });
    let read = |mip, size| {
        let mut texels = vec![0; size];
        device
            .read_texture_level(&image, mip, 0, &mut texels)
            .expect("slang-rhi reads the level");
        texels
    };
    let drawn = [[255, 0, 0, 255].repeat(8), [50, 60, 70, 80].repeat(8)].concat();
    assert_eq!(read(1, 64), drawn);
    assert_eq!(read(0, 256), large);
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_indexed_draw_takes_its_indices_and_base_vertex_from_the_arguments_that_a_pass_wrote() {
    let (options, messages) = options(true);
    let device = open(&options);
    let pipeline = red_pipeline(&device);
    let target = target(&device);
    let vertices = halves(&device, BufferUsage::empty());
    let indices = index_buffer(&device, &[0, 6, 7, 8, 9, 10, 11], BufferUsage::empty());
    for (base_vertex_location, expected) in [
        (0, [false, false, true, true]),
        (-6, [true, true, false, false]),
    ] {
        let writer = Writer::new(
            &device,
            &DrawIndexedArguments {
                index_count_per_instance: 6,
                instance_count: 1,
                start_index_location: 1,
                base_vertex_location,
                start_instance_location: 0,
            }
            .to_bytes(),
        );
        submit(&queue(&device), |encoder| {
            writer.record(encoder);
            render(encoder, &target, &pipeline, |pass| {
                pass.set_vertex_buffers(&[&vertices])?;
                pass.set_index_buffer(&indices)?;
                pass.draw_indexed_indirect(&writer.arguments, OFFSET, valid())
            });
        });
        assert_eq!(red_rows(&device, &target), expected);
    }
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_indirect_dispatch_without_a_pipeline_or_with_an_unsuitable_buffer_or_offset_is_refused() {
    let (options, messages) = options(true);
    let device = open(&options);
    let other = open(&options);
    let pipeline = pipeline_entry(&device, "mark", MARK, "computeMain");
    let values = float_buffer(&device, &[0.0; 16]);
    let arguments = argument_buffer(&device, 16, BufferUsage::empty());
    let foreign = argument_buffer(&other, 16, BufferUsage::empty());
    submit(&queue(&device), |encoder| {
        assert_refused(
            encoder.compute_pass(|pass| pass.dispatch_indirect(&arguments, 0, valid())),
            Operation::DispatchIndirect,
        );
        for (buffer, offset) in [
            (&foreign, 0),
            (&values, 0),
            (&arguments, 2),
            (&arguments, 8),
            (&arguments, u64::MAX - 3),
        ] {
            assert_refused(
                mark(encoder, &pipeline, &values, (buffer, offset)),
                Operation::DispatchIndirect,
            );
        }
    });
    assert_eq!(read(&device, &values), [0.0; 16]);
    assert_eq!(messages.errors(), []);
}

/// A kernel that adds 1 to its value when the depth that it samples is above
/// 0.25, and writes two textures.
const CHECKED: &str = r#"
Texture2D<float> source;
RWTexture2D<float> target;
[format("r16f")] RWTexture2D<float> declared;
SamplerComparisonState comparison;
RWStructuredBuffer<float> values;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    values[0] = values[0] + source.SampleCmpLevelZero(comparison, float2(0.5, 0.5), 0.25);
    target[thread.xy] = 1.0;
    declared[thread.xy] = 1.0;
}
"#;

/// The textures that a bind of [`CHECKED`] sets.
#[derive(Clone)]
struct Textures {
    source: Texture,
    target: Texture,
    declared: Texture,
}

/// Creates a texture of 4 by 4 texels that a shader reads and writes.
fn read_write(device: &Device, format: Format) -> Texture {
    let usage = TextureUsage::SHADER_RESOURCE | TextureUsage::UNORDERED_ACCESS;
    device
        .create_texture(&TextureDesc::new([4, 4], format, usage), None)
        .expect("slang-rhi creates the texture")
}

/// Runs an indirect dispatch with textures that suit [`CHECKED`], and checks
/// that a bind of those that `change` returns fails with `operation` and `text`
/// and that the indirect dispatch after it is refused and does not run.
fn check_refused_bind(
    change: impl FnOnce(&Device, Textures) -> Textures,
    operation: Operation,
    text: &str,
) {
    let (options, messages) = options(true);
    let device = open(&options);
    let pipeline = pipeline_entry(&device, "checked", CHECKED, "computeMain");
    let values = float_buffer(&device, &[0.0]);
    let usage = TextureUsage::DEPTH_STENCIL | TextureUsage::SHADER_RESOURCE;
    let suitable = Textures {
        source: device
            .create_texture(&TextureDesc::new([4, 4], Format::D32Float, usage), None)
            .expect("slang-rhi creates the depth texture"),
        target: read_write(&device, Format::R32Float),
        declared: read_write(&device, Format::R16Float),
    };
    let refused = change(&device, suitable.clone());
    let comparison = device
        .create_sampler(&SamplerDesc::new().with_comparison(ComparisonFunc::Less))
        .expect("slang-rhi creates the sampler");
    let groups = DispatchArguments {
        thread_groups: [1, 1, 1],
    };
    let arguments = device
        .create_buffer(
            &BufferDesc::new(12, BufferUsage::INDIRECT_ARGUMENT),
            Some(&groups.to_bytes()),
        )
        .expect("slang-rhi creates the argument buffer");
    submit(&queue(&device), |encoder| {
        encoder
            .render_pass(
                &RenderPassDesc::depth(&suitable.source, DepthLoadOp::Clear(0.5)),
                |_pass| slang_rhi::Result::Ok(()),
            )
            .expect("the pass records");
        encoder
            .compute_pass(|pass| {
                let mut bind = |textures: &Textures| {
                    pass.bind_pipeline(&pipeline, |root| {
                        root.set_texture(root.offset_of("source")?, &textures.source)?;
                        root.set_texture(root.offset_of("target")?, &textures.target)?;
                        root.set_texture(root.offset_of("declared")?, &textures.declared)?;
                        root.set_sampler(root.offset_of("comparison")?, &comparison)?;
                        set_buffer(root, "values", &values)
                    })?;
                    pass.dispatch_indirect(&arguments, 0, valid())
                };
                bind(&suitable)?;
                let error = bind(&refused).expect_err(text);
                assert!(error.to_string().contains(text), "{error}");
                assert_refused(Err(error), operation);
                let error = pass
                    .dispatch_indirect(&arguments, 0, valid())
                    .expect_err("the bind failed");
                assert!(
                    error
                        .to_string()
                        .contains("no pipeline is bound in the pass"),
                    "{error}"
                );
                assert_refused(Err(error), Operation::DispatchIndirect);
                slang_rhi::Result::Ok(())
            })
            .expect("the pass records");
    });
    assert_eq!(read(&device, &values), [1.0]);
    assert_eq!(messages.errors(), []);
}

#[test]
fn an_indirect_dispatch_is_refused_after_a_bind_of_a_texture_of_another_shape_or_kind() {
    let usage = TextureUsage::SHADER_RESOURCE;
    for (desc, text) in [
        (
            TextureDesc::new_2d_array([4, 4], 2, Format::R32Float, usage),
            "the texture has the shape D2Array",
        ),
        (
            TextureDesc::new([4, 4], Format::R32Uint, usage),
            "a shader reads the format R32Uint as",
        ),
    ] {
        check_refused_bind(
            |device, textures| Textures {
                source: device
                    .create_texture(&desc, None)
                    .expect("slang-rhi creates the texture"),
                ..textures
            },
            Operation::SetTexture,
            text,
        );
    }
}

#[test]
fn an_indirect_dispatch_is_refused_after_a_bind_of_a_texture_that_no_shader_can_write() {
    let usage = TextureUsage::SHADER_RESOURCE;
    for (desc, text) in [
        (
            TextureDesc::new([4, 4], Format::R32Float, usage),
            "needs the use UNORDERED_ACCESS",
        ),
        (
            TextureDesc::new(
                [4, 4],
                Format::R32Float,
                usage | TextureUsage::UNORDERED_ACCESS,
            )
            .with_mip_count(2),
            "bind a view of one",
        ),
    ] {
        check_refused_bind(
            |device, textures| Textures {
                target: device
                    .create_texture(&desc, None)
                    .expect("slang-rhi creates the texture"),
                ..textures
            },
            Operation::SetTexture,
            text,
        );
    }
}

#[test]
fn an_indirect_dispatch_is_refused_after_a_bind_of_a_texture_of_another_declared_format() {
    check_refused_bind(
        |device, textures| Textures {
            declared: read_write(device, Format::R32Float),
            ..textures
        },
        Operation::SetTexture,
        "the parameter `declared` has another format than the texture, whose format is R32Float",
    );
}

#[test]
fn an_indirect_dispatch_is_refused_after_a_bind_that_reads_and_writes_one_subresource() {
    check_refused_bind(
        |_device, textures| Textures {
            source: textures.target.clone(),
            ..textures
        },
        Operation::BindComputePipeline,
        "take the mip level 0 of the layer 0 of one texture",
    );
}

#[test]
fn an_indirect_dispatch_is_refused_after_a_bind_whose_sampler_suits_no_texture() {
    check_refused_bind(
        |device, textures| Textures {
            source: read_write(device, Format::R32Float),
            ..textures
        },
        Operation::BindComputePipeline,
        "a sampler compares, and no texture that the bind reads has a depth format",
    );
}

#[test]
fn an_indirect_draw_without_its_buffers_or_with_a_buffer_of_two_uses_is_refused() {
    let (options, messages) = options(true);
    let device = open(&options);
    let pipeline = red_pipeline(&device);
    let target = target(&device);
    let vertices = halves(&device, BufferUsage::INDIRECT_ARGUMENT);
    let indices = index_buffer(&device, &[0; 6], BufferUsage::INDIRECT_ARGUMENT);
    let desc = BufferDesc::new(
        20,
        BufferUsage::INDIRECT_ARGUMENT | BufferUsage::VERTEX_BUFFER,
    );
    let arguments = device
        .create_buffer(&desc, Some(&[0; 20]))
        .expect("slang-rhi creates the argument buffer");
    submit(&queue(&device), |encoder| {
        render(encoder, &target, &pipeline, |pass| {
            assert_refused(
                pass.draw_indirect(&arguments, 0, valid()),
                Operation::DrawIndirect,
            );
            pass.set_vertex_buffers(&[&vertices])?;
            assert_refused(
                pass.draw_indexed_indirect(&arguments, 0, valid()),
                Operation::DrawIndexedIndirect,
            );
            assert_refused(
                pass.draw_indirect(&arguments, 8, valid()),
                Operation::DrawIndirect,
            );
            assert_refused(
                pass.draw_indirect(&vertices, 0, valid()),
                Operation::DrawIndirect,
            );
            pass.set_index_buffer(&indices)?;
            assert_refused(
                pass.draw_indexed_indirect(&indices, 0, valid()),
                Operation::DrawIndexedIndirect,
            );
            assert_refused(
                pass.draw_indexed_indirect(&arguments, 4, valid()),
                Operation::DrawIndexedIndirect,
            );
            pass.draw_indexed_indirect(&arguments, 0, valid())?;
            pass.set_vertex_buffers(&[&arguments])?;
            assert_refused(pass.draw(1, 1), Operation::Draw);
            Ok(())
        });
    });
    assert_eq!(red_rows(&device, &target), [false; 4]);
    assert_eq!(messages.errors(), []);
}

#[cfg(feature = "cuda")]
#[test]
fn a_dispatch_runs_with_the_arguments_that_an_earlier_pass_wrote_on_cuda() {
    let Some((device, messages)) = cuda_device(
        "gpu::indirect::a_dispatch_runs_with_the_arguments_that_an_earlier_pass_wrote_on_cuda",
    ) else {
        return;
    };
    check_dispatch(&device);
    assert_eq!(messages.errors(), []);
}
