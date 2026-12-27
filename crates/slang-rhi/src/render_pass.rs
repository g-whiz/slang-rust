use std::cell::RefCell;
use std::marker::PhantomData;
use std::ptr::{self, NonNull};

use slang_rhi_sys::{
    IBuffer, ICommandEncoder, IDevice, IRenderPassEncoder, IRenderPipeline, ITexture, ITextureView,
};

use crate::acceleration::Recording;
use crate::buffer::{Buffer, BufferUsage, Region, check_region};
use crate::command::{CommandEncoder, run_then_end};
use crate::error::{self, Error, Operation, Result};
use crate::format::Format;
use crate::guard;
use crate::indirect::{
    Command, DrawKind, IndirectPromise, PassUses, argument_pair, check_arguments,
};
use crate::owned::Owned;
use crate::parameters::Parameters;
use crate::render_pipeline::{InputSlotClass, MAX_VERTEX_STREAMS, RenderPipeline, StreamLayout};
use crate::resource_table::{Access, HeapUse, check_heap_use, prepare_pass};
use crate::shader_object::{self, Pass, ShaderObject, TextureRecord};
use crate::texture::{Texture, TextureDimension, TextureUsage};
use crate::texture_access::{PassTextures, Subresources};
use crate::texture_view::TextureView;

/// What a render pass does with the contents of its colour target when it
/// begins.
///
/// # Examples
///
/// See the example of [`CommandEncoder::render_pass`].
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum ColourLoadOp {
    /// The pass keeps the contents of the target. A texture that was never
    /// written, neither by initial data nor by a pass, holds undefined
    /// contents.
    Load,
    /// The pass clears the target to the colour of red, green, blue, and
    /// alpha, each from 0 to 1 for a format whose values range from 0 to 1.
    Clear([f32; 4]),
}

/// What a render pass does with the contents of its depth target when it
/// begins.
///
/// # Examples
///
/// See the example of [`CommandEncoder::render_pass`].
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum DepthLoadOp {
    /// The pass keeps the contents of the target. A depth texture that no
    /// pass has written holds undefined contents.
    Load,
    /// The pass clears the target to the depth, from 0 to 1.
    Clear(f32),
}

/// The colour target of a render pass, a whole texture or a view.
#[derive(Clone, Copy, Debug)]
enum ColourTarget<'t> {
    Texture(&'t Texture),
    View(&'t TextureView),
}

impl<'t> ColourTarget<'t> {
    fn texture(self) -> &'t Texture {
        match self {
            Self::Texture(texture) => texture,
            Self::View(view) => view.texture(),
        }
    }

    fn view(self) -> NonNull<ITextureView> {
        match self {
            Self::Texture(texture) => texture.default_view(),
            Self::View(view) => view.as_non_null(),
        }
    }

    fn target(self) -> Target {
        match self {
            Self::Texture(texture) => Target::of(texture),
            Self::View(view) => Target::of_part(view.texture(), view.subresources(), false),
        }
    }
}

/// The description of a render pass that [`CommandEncoder::render_pass`]
/// records: a colour target, a depth target, or both, each with what the pass
/// does with its contents when it begins.
///
/// Create one with [`RenderPassDesc::colour`], [`RenderPassDesc::colour_view`],
/// or [`RenderPassDesc::depth`], so a description always has a target.
///
/// The pass stores what it draws into each target. A pass with a depth
/// target alone draws nothing, and clears or keeps that target.
///
/// # Examples
///
/// See the example of [`CommandEncoder::render_pass`].
#[derive(Clone, Copy, Debug)]
pub struct RenderPassDesc<'t> {
    colour: Option<(ColourTarget<'t>, ColourLoadOp)>,
    depth: Option<(&'t Texture, DepthLoadOp)>,
}

impl<'t> RenderPassDesc<'t> {
    /// Creates the description of a pass that draws into `texture` as its
    /// colour target, whose contents the pass loads or clears as `load` says.
    ///
    /// The texture has the shape [`TextureDimension::D2`] and one mip level.
    /// [`RenderPassDesc::colour_view`] draws into a part of any other. Add a
    /// depth target with [`RenderPassDesc::with_depth_target`].
    ///
    /// # Examples
    ///
    /// See the example of [`CommandEncoder::render_pass`].
    #[must_use]
    pub fn colour(texture: &'t Texture, load: ColourLoadOp) -> Self {
        Self {
            colour: Some((ColourTarget::Texture(texture), load)),
            depth: None,
        }
    }

    /// Creates the description of a pass that draws into `view`, a view of one
    /// mip level of one layer of a texture, as its colour target, whose
    /// contents the pass loads or clears as `load` says.
    ///
    /// The size of the target is that of the mip level.
    ///
    /// # Examples
    ///
    /// This example clears the second mip level of the third layer of an array:
    ///
    /// ```
    /// use slang_rhi::{ColourLoadOp, CommandEncoder, RenderPassDesc, Texture, TextureViewDesc};
    ///
    /// fn clear(encoder: &mut CommandEncoder, array: &Texture) -> slang_rhi::Result<()> {
    ///     let desc = TextureViewDesc::new().with_mips(1..2).with_layers(2..3);
    ///     let view = array.view(&desc)?;
    ///     encoder.render_pass(
    ///         &RenderPassDesc::colour_view(&view, ColourLoadOp::Clear([0.0; 4])),
    ///         |_pass| Ok(()),
    ///     )
    /// }
    /// # let _ = clear;
    /// ```
    #[must_use]
    pub fn colour_view(view: &'t TextureView, load: ColourLoadOp) -> Self {
        Self {
            colour: Some((ColourTarget::View(view), load)),
            depth: None,
        }
    }

    /// Creates the description of a pass with `texture` as its depth target,
    /// whose contents the pass loads or clears as `load` says.
    ///
    /// A pass with a depth target alone cannot draw. Add a colour target with
    /// [`RenderPassDesc::with_colour_target`] to draw with depth.
    ///
    /// # Examples
    ///
    /// This example clears a depth texture to the depth 1:
    ///
    /// ```
    /// use slang_rhi::{CommandEncoder, DepthLoadOp, RenderPassDesc, Texture};
    ///
    /// fn clear(encoder: &mut CommandEncoder, depth: &Texture) -> slang_rhi::Result<()> {
    ///     encoder.render_pass(
    ///         &RenderPassDesc::depth(depth, DepthLoadOp::Clear(1.0)),
    ///         |_pass| Ok(()),
    ///     )
    /// }
    /// # let _ = clear;
    /// ```
    #[must_use]
    pub fn depth(texture: &'t Texture, load: DepthLoadOp) -> Self {
        Self {
            colour: None,
            depth: Some((texture, load)),
        }
    }

    /// Returns a copy that draws into `texture` as its colour target, whose
    /// contents the pass loads or clears as `load` says.
    ///
    /// # Examples
    ///
    /// See the example of [`CommandEncoder::render_pass`].
    #[must_use]
    pub fn with_colour_target(self, texture: &'t Texture, load: ColourLoadOp) -> Self {
        Self {
            colour: Some((ColourTarget::Texture(texture), load)),
            ..self
        }
    }

    /// Returns a copy that draws into `view`, a view of one mip level of one
    /// layer of a texture, as its colour target, whose contents the pass loads
    /// or clears as `load` says.
    ///
    /// # Examples
    ///
    /// See the example of [`RenderPassDesc::colour_view`].
    #[must_use]
    pub fn with_colour_target_view(self, view: &'t TextureView, load: ColourLoadOp) -> Self {
        Self {
            colour: Some((ColourTarget::View(view), load)),
            ..self
        }
    }

    /// Returns a copy that tests and writes depth in `texture` as its depth
    /// target, whose contents the pass loads or clears as `load` says.
    ///
    /// # Examples
    ///
    /// See the example of [`CommandEncoder::render_pass`].
    #[must_use]
    pub fn with_depth_target(self, texture: &'t Texture, load: DepthLoadOp) -> Self {
        Self {
            depth: Some((texture, load)),
            ..self
        }
    }
}

/// What a render pass knows of one of its targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Target {
    texture: NonNull<ITexture>,
    format: Format,
    usage: TextureUsage,
    dimension: TextureDimension,
    range: Subresources,
    /// Whether the program gave the texture itself and not a view of it.
    whole: bool,
    /// The width and the height of the first mip level of the range.
    size: [u32; 2],
}

impl Target {
    fn of(texture: &Texture) -> Self {
        Self::of_part(texture, texture.subresources(), true)
    }

    fn of_part(texture: &Texture, range: Subresources, whole: bool) -> Self {
        let [width, height, _] = texture.mip_extent(range.mip).unwrap_or_default();
        Self {
            texture: texture.as_non_null(),
            format: texture.format(),
            usage: texture.usage(),
            dimension: texture.dimension(),
            range,
            whole,
            size: [width, height],
        }
    }
}

/// Checks the targets of a render pass: a colour target of a colour format
/// with the use of a render target, which is a two-dimensional texture of one
/// mip level or a view of one mip level of one layer, a depth target of [`Format::D32Float`]
/// with the use of a depth target and, beside a colour target, its size, and a
/// clear depth from 0 to 1.
fn check_targets(
    colour: Option<Target>,
    depth: Option<Target>,
    depth_load: Option<DepthLoadOp>,
) -> Result<()> {
    let invalid = |detail: String| Err(Error::invalid(Operation::BeginRenderPass, detail));
    if let Some(colour) = colour {
        if colour.format.is_depth() {
            return invalid(format!(
                "the colour target has the depth format {:?}",
                colour.format
            ));
        }
        if !colour.usage.contains(TextureUsage::RENDER_TARGET) {
            return invalid(String::from(
                "the colour target does not have the use RENDER_TARGET",
            ));
        }
        if (colour.range.mip_count, colour.range.layer_count) != (1, 1)
            || (colour.whole && colour.dimension != TextureDimension::D2)
        {
            return invalid(format!(
                "the colour target covers {} mip levels of {} layers of the shape {:?}, and a pass draws into a D2 texture of one mip level or a view of one mip level of one layer",
                colour.range.mip_count, colour.range.layer_count, colour.dimension
            ));
        }
    }
    if let Some(depth) = depth {
        if depth.format != Format::D32Float {
            return invalid(format!(
                "the depth target has the format {:?}, and not D32Float",
                depth.format
            ));
        }
        if !depth.usage.contains(TextureUsage::DEPTH_STENCIL) {
            return invalid(String::from(
                "the depth target does not have the use DEPTH_STENCIL",
            ));
        }
        if let Some(colour) = colour
            && colour.size != depth.size
        {
            return invalid(format!(
                "the depth target of {:?} texels differs from the colour target of {:?} texels",
                depth.size, colour.size
            ));
        }
    }
    if let Some(DepthLoadOp::Clear(value)) = depth_load
        && !(0.0..=1.0).contains(&value)
    {
        return invalid(format!(
            "the clear depth {value} is outside the range from 0 to 1"
        ));
    }
    Ok(())
}

/// The kind of a draw, with the counts of a direct draw or the argument buffer
/// of an indirect one, whose counts only the device reads.
#[derive(Clone, Copy, Debug)]
enum Draw {
    Vertices { vertices: u32, instances: u32 },
    Indices { indices: u32, instances: u32 },
    Indirect(NonNull<IBuffer>, DrawKind),
}

impl Draw {
    /// Returns the operation that an error of the draw reports.
    fn operation(self) -> Operation {
        match self {
            Self::Vertices { .. } | Self::Indices { .. } => Operation::Draw,
            Self::Indirect(_, kind) => Command::Draw(kind).operation(),
        }
    }

    /// Returns the argument buffer of an indirect draw.
    fn arguments(self) -> Option<NonNull<IBuffer>> {
        match self {
            Self::Vertices { .. } | Self::Indices { .. } => None,
            Self::Indirect(arguments, _) => Some(arguments),
        }
    }
}

/// Checks that the formats of a bound pipeline, `pipeline`, equal those of
/// the targets of the pass, `colour` and `depth`, for `operation`.
fn check_formats(
    colour: Option<Format>,
    depth: Option<Format>,
    pipeline: (Format, Option<Format>),
    operation: Operation,
) -> Result<()> {
    let (pipeline_colour, pipeline_depth) = pipeline;
    if colour != Some(pipeline_colour) {
        return Err(Error::invalid(
            operation,
            format!(
                "the pipeline draws into a colour target of {pipeline_colour:?}, and the pass has {colour:?}"
            ),
        ));
    }
    if depth != pipeline_depth {
        return Err(Error::invalid(
            operation,
            format!(
                "the pipeline has the depth format {pipeline_depth:?}, and the depth target of the pass {depth:?}"
            ),
        ));
    }
    Ok(())
}

/// Returns whether a buffer of `size` bytes holds `count` elements of
/// `stride` bytes, the last of which reads `attribute_size` bytes.
fn holds(size: u64, count: u32, stride: u32, attribute_size: u32) -> bool {
    match count.checked_sub(1) {
        None => true,
        Some(last) => u64::from(last)
            .checked_mul(u64::from(stride))
            .and_then(|start| start.checked_add(u64::from(attribute_size)))
            .is_some_and(|end| end <= size),
    }
}

/// Checks that a buffer of `sizes` is set for each stream of `streams`, and
/// that it holds `instance_count` elements for a stream that steps for each
/// instance and `vertex_count` elements for a stream that steps for each
/// vertex, for `operation`.
///
/// A count of `None` is one that the host does not know, which leaves the size
/// of the buffers unchecked.
fn check_vertex_buffers(
    streams: &[StreamLayout],
    sizes: &[u64],
    vertex_count: Option<u32>,
    instance_count: Option<u32>,
    operation: Operation,
) -> Result<()> {
    for (index, stream) in streams.iter().enumerate() {
        let Some(size) = sizes.get(index) else {
            return Err(Error::invalid(
                operation,
                format!("no vertex buffer is set for the vertex stream {index}"),
            ));
        };
        let count = match stream.slot_class {
            InputSlotClass::PerInstance => instance_count,
            InputSlotClass::PerVertex => vertex_count,
        };
        if let Some(count) = count
            && !holds(*size, count, stream.stride, stream.attribute_size)
        {
            return Err(Error::invalid(
                operation,
                format!(
                    "the vertex buffer of {size} bytes of the stream {index} does not hold {count} elements of {} bytes",
                    stream.stride
                ),
            ));
        }
    }
    Ok(())
}

/// Checks that an index buffer of `size` bytes is set and holds `count`
/// indices of 32 bits when the host knows the count, for `operation`.
fn check_index_buffer(size: Option<u64>, count: Option<u32>, operation: Operation) -> Result<()> {
    let Some(size) = size else {
        return Err(Error::invalid(
            operation,
            "no index buffer is set for a draw with indices",
        ));
    };
    if let Some(count) = count
        && !holds(size, count, 4, 4)
    {
        return Err(Error::invalid(
            operation,
            format!("the index buffer of {size} bytes does not hold {count} indices of 4 bytes"),
        ));
    }
    Ok(())
}

/// Returns the raw arguments of a draw of `count` vertices or indices and
/// `instances` instances.
fn draw_arguments(count: u32, instances: u32) -> slang_rhi_sys::DrawArguments {
    slang_rhi_sys::DrawArguments {
        vertexCount: count,
        instanceCount: instances,
        ..slang_rhi_sys::DrawArguments::default()
    }
}

/// Returns the raw colour attachment of the view `view` of a colour target,
/// which the pass loads or clears as `load` says and stores, with every
/// field written.
fn colour_attachment(
    view: NonNull<ITextureView>,
    load: ColourLoadOp,
) -> slang_rhi_sys::RenderPassColorAttachment {
    let (load_op, clear) = match load {
        ColourLoadOp::Load => (slang_rhi_sys::LoadOp::Load, [0.0; 4]),
        ColourLoadOp::Clear(colour) => (slang_rhi_sys::LoadOp::Clear, colour),
    };
    slang_rhi_sys::RenderPassColorAttachment {
        view: view.as_ptr(),
        resolveTarget: ptr::null_mut(),
        loadOp: load_op,
        storeOp: slang_rhi_sys::StoreOp::Store,
        clearValue: clear,
    }
}

/// Returns the render state of a draw into a target of `size` texels, with
/// one viewport and one scissor rectangle over the whole target and the
/// depth range from 0 to 1, the vertex buffers `vertex`, and the index
/// buffer `index` of 32-bit indices, for `operation`.
fn render_state(
    size: [u32; 2],
    vertex: &[NonNull<IBuffer>],
    index: Option<NonNull<IBuffer>>,
    operation: Operation,
) -> Result<slang_rhi_sys::RenderState> {
    let [width, height] = size;
    let mut state = slang_rhi_sys::RenderState::default();
    let extent = |value: u32| {
        u16::try_from(value).map(f32::from).map_err(|_large| {
            Error::invalid(
                operation,
                format!("the target of {width} by {height} texels is too large for a viewport"),
            )
        })
    };
    state.viewports[0] = slang_rhi_sys::Viewport {
        originX: 0.0,
        originY: 0.0,
        extentX: extent(width)?,
        extentY: extent(height)?,
        minZ: 0.0,
        maxZ: 1.0,
    };
    state.viewportCount = 1;
    state.scissorRects[0] = slang_rhi_sys::ScissorRect {
        minX: 0,
        minY: 0,
        maxX: width,
        maxY: height,
    };
    state.scissorRectCount = 1;
    for (slot, buffer) in state.vertexBuffers.iter_mut().zip(vertex) {
        *slot = slang_rhi_sys::BufferOffsetPair {
            buffer: buffer.as_ptr(),
            offset: 0,
        };
    }
    state.vertexBufferCount = u32::try_from(vertex.len().min(state.vertexBuffers.len()))
        .map_err(|_overflow| Error::invalid(operation, "too many vertex buffers"))?;
    state.indexBuffer = slang_rhi_sys::BufferOffsetPair {
        buffer: index.map_or(ptr::null_mut(), NonNull::as_ptr),
        offset: 0,
    };
    state.indexFormat = slang_rhi_sys::IndexFormat::Uint32;
    Ok(state)
}

/// A buffer that a render pass holds for its draws, with its size.
#[derive(Clone, Debug)]
pub(crate) struct PassBuffer {
    raw: Owned<IBuffer>,
    size: u64,
}

/// The pipeline that a render pass has bound, with what its draws check.
#[derive(Debug)]
pub(crate) struct BoundPipeline {
    raw: Owned<IRenderPipeline>,
    formats: (Format, Option<Format>),
    streams: Vec<StreamLayout>,
}

/// A render pass of a command encoder, in which render pipelines are bound
/// and draw into the targets of the pass.
///
/// A pass exists only inside the closure of
/// [`CommandEncoder::render_pass`], which begins it before the closure runs
/// and ends it after the closure returns, so no pass outlives its closure.
/// Each draw sets one viewport and one scissor rectangle over the whole
/// colour target, with the depth range from 0 to 1. Clip space has its y
/// axis up and the top row of a target at y = 1, and the fragment at the
/// top-left texel of a target has the position (0.5, 0.5), on both graphics
/// APIs.
///
/// The parts of a primitive whose depth lies outside the range from 0 to 1
/// differ between the graphics APIs. On Vulkan, slang-rhi clamps their depth
/// to that range instead of clipping them, so they are drawn, while
/// Direct3D 12 clips them, so they are not drawn.
///
/// A pass is neither [`Send`] nor [`Sync`], because slang-rhi documents no
/// rule for the use of its objects from several threads.
///
/// # Examples
///
/// See the example of [`CommandEncoder::render_pass`].
///
/// A pass cannot leave its closure, so this example, which tries to keep the
/// pass after the closure, does not compile:
///
/// ```compile_fail,E0521
/// use slang_rhi::{CommandEncoder, RenderPassDesc};
///
/// fn escape(encoder: &mut CommandEncoder, desc: &RenderPassDesc<'_>) -> slang_rhi::Result<()> {
///     let mut kept = None;
///     encoder.render_pass(desc, |pass| {
///         kept = Some(pass);
///         slang_rhi::Result::Ok(())
///     })?;
///     drop(kept);
///     Ok(())
/// }
/// ```
///
/// The root shader object cannot leave the closure of
/// [`RenderPassEncoder::bind_pipeline`] either, so this example does not
/// compile:
///
/// ```compile_fail,E0521
/// use slang_rhi::{RenderPassEncoder, RenderPipeline};
///
/// fn escape(
///     pass: &mut RenderPassEncoder<'_>,
///     pipeline: &RenderPipeline,
/// ) -> slang_rhi::Result<()> {
///     let mut kept = None;
///     pass.bind_pipeline(pipeline, |root| {
///         kept = Some(root);
///         slang_rhi::Result::Ok(())
///     })?;
///     drop(kept);
///     Ok(())
/// }
/// ```
///
/// A pass cannot move to another thread, so this example does not compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::RenderPassEncoder<'static>>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::RenderPassEncoder<'static>>();
/// ```
#[derive(Debug)]
pub struct RenderPassEncoder<'e> {
    raw: NonNull<IRenderPassEncoder>,
    device: NonNull<IDevice>,
    colour: Option<Target>,
    depth: Option<Target>,
    pipeline: Option<BoundPipeline>,
    heap: HeapUse,
    vertex_buffers: Vec<PassBuffer>,
    index_buffer: Option<PassBuffer>,
    textures: TextureRecord,
    uses: PassUses,
    recording: &'e RefCell<Recording>,
    encoder: PhantomData<&'e mut ()>,
}

impl CommandEncoder {
    /// Records a render pass with the targets of `desc`, in which `f` binds
    /// render pipelines, sets their parameters and buffers, and draws, and
    /// returns the value of `f`.
    ///
    /// The method begins the pass, runs `f`, and ends the pass, whether `f`
    /// returns a value or an error or panics. A panic of `f` continues after
    /// the pass has ended. A pass whose only target is a depth target clears
    /// or keeps that target and cannot draw.
    ///
    /// `f` returns an error of any type that an [`Error`] of this crate
    /// converts into, as the section
    /// [Errors in the closure of a pass](crate#errors-in-the-closure-of-a-pass)
    /// states.
    ///
    /// # Examples
    ///
    /// This example draws a triangle with a colour from a vertex buffer into
    /// a texture of 4 by 4 texels and reads it back. It needs a GPU driver at
    /// run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::{Component, GlobalSession, Stage};
    /// use slang_rhi::{
    ///     BufferDesc, BufferUsage, ColourLoadOp, Device, DeviceDesc, Format, RenderPassDesc,
    ///     RenderPipelineDesc, TextureDesc, TextureUsage, VertexFormat, VertexStreamDesc,
    /// };
    ///
    /// const SHADER: &str = r#"
    /// struct Output { float4 position : SV_Position; };
    ///
    /// [shader("vertex")]
    /// Output vertex_main(float2 position : POSITION)
    /// {
    ///     Output output;
    ///     output.position = float4(position, 0.0, 1.0);
    ///     return output;
    /// }
    ///
    /// [shader("fragment")]
    /// float4 fragment_main() : SV_Target
    /// {
    ///     return float4(1.0, 0.0, 0.0, 1.0);
    /// }
    /// "#;
    ///
    /// let device = Device::new(&DeviceDesc::new(GlobalSession::new()?))?;
    /// let session = device.slang_session();
    /// let module = session
    ///     .load_module_from_source("triangle", "triangle.slang", SHADER)?
    ///     .into_value();
    /// let vertex = module
    ///     .entry_point_with_stage("vertex_main", Stage::Vertex)?
    ///     .into_value();
    /// let fragment = module
    ///     .entry_point_with_stage("fragment_main", Stage::Fragment)?
    ///     .into_value();
    /// let linked = session
    ///     .compose(&[
    ///         Component::Module(&module),
    ///         Component::EntryPoint(&vertex),
    ///         Component::EntryPoint(&fragment),
    ///     ])?
    ///     .into_value()
    ///     .link()?
    ///     .into_value();
    /// let program = device.create_shader_program(&linked)?;
    /// let desc = RenderPipelineDesc::new(Format::Rgba8Unorm).with_vertex_streams([
    ///     VertexStreamDesc::new(VertexFormat::Rg32Float, 0, "POSITION", 0),
    /// ]);
    /// let pipeline = device.create_render_pipeline(&program, &desc)?;
    ///
    /// let corners: Vec<u8> = [-1.0_f32, -1.0, 3.0, -1.0, -1.0, 3.0]
    ///     .iter()
    ///     .flat_map(|value| value.to_le_bytes())
    ///     .collect();
    /// let vertices = device.create_buffer(
    ///     &BufferDesc::new(24, BufferUsage::VERTEX_BUFFER),
    ///     Some(&corners),
    /// )?;
    /// let target = device.create_texture(
    ///     &TextureDesc::new(
    ///         [4, 4],
    ///         Format::Rgba8Unorm,
    ///         TextureUsage::RENDER_TARGET | TextureUsage::COPY_SOURCE,
    ///     ),
    ///     None,
    /// )?;
    ///
    /// let queue = device.queue()?;
    /// let mut encoder = queue.create_command_encoder()?;
    /// let pass = RenderPassDesc::colour(&target, ColourLoadOp::Clear([0.0; 4]));
    /// encoder.render_pass(&pass, |pass| {
    ///     pass.bind_pipeline(&pipeline, |_root| slang_rhi::Result::Ok(()))?;
    ///     pass.set_vertex_buffers(&[&vertices])?;
    ///     pass.draw(3, 1)
    /// })?;
    /// queue.submit([encoder.finish()?])?;
    /// queue.wait_on_host()?;
    ///
    /// let mut texels = vec![0_u8; 64];
    /// device.read_texture(&target, &mut texels)?;
    /// assert!(
    ///     texels
    ///         .chunks_exact(4)
    ///         .all(|texel| texel == [255, 0, 0, 255])
    /// );
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the error that `f` returns. Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, on a device of the type
    /// [`DeviceType::Cuda`](crate::DeviceType::Cuda) or
    /// [`DeviceType::Cpu`](crate::DeviceType::Cpu). Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when a target belongs to another
    /// device, when the colour target has a depth format or lacks the use
    /// [`TextureUsage::RENDER_TARGET`], when it is neither a texture of the
    /// shape [`TextureDimension::D2`] with one mip level nor a view of one mip
    /// level of one layer, when the depth target is not of
    /// [`Format::D32Float`], lacks the use [`TextureUsage::DEPTH_STENCIL`],
    /// or differs in size from the colour target, or when the clear depth is
    /// outside the range from 0 to 1. Returns an error of kind
    /// [`ErrorKind::Failed`](crate::ErrorKind::Failed) when slang-rhi begins
    /// no pass.
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// an attached resource table does not fit the pass, as
    /// [`CommandEncoder::attach_resource_table`] states.
    ///
    /// # Platform support
    ///
    /// On Vulkan, slang-rhi does not synchronize two passes into the same
    /// target, one right after the other. When the second pass loads the
    /// target, it may load old contents on some GPUs. This was not observed.
    /// Record the draws in one pass to order them.
    pub fn render_pass<R, E: From<Error>>(
        &mut self,
        desc: &RenderPassDesc<'_>,
        f: impl FnOnce(&mut RenderPassEncoder<'_>) -> std::result::Result<R, E>,
    ) -> std::result::Result<R, E> {
        error::check_device_type(
            self.device().info().device_type(),
            Operation::BeginRenderPass,
        )?;
        let device = self.device().as_non_null();
        for (texture, kind) in [
            (desc.colour.map(|(target, _)| target.texture()), "colour"),
            (desc.depth.map(|(texture, _)| texture), "depth"),
        ] {
            if texture.is_some_and(|texture| texture.device_ptr() != device) {
                return Err(Error::invalid(
                    Operation::BeginRenderPass,
                    format!("the {kind} target belongs to another device"),
                )
                .into());
            }
        }
        let colour = desc.colour.map(|(target, _)| target.target());
        let depth = desc.depth.map(|(texture, _)| Target::of(texture));
        check_targets(colour, depth, desc.depth.map(|(_, load)| load))?;
        let colour_attachment = desc
            .colour
            .map(|(target, load)| colour_attachment(target.view(), load));
        let depth_attachment = desc.depth.map(|(texture, load)| {
            let (load_op, clear) = match load {
                DepthLoadOp::Load => (slang_rhi_sys::LoadOp::Load, 1.0),
                DepthLoadOp::Clear(depth) => (slang_rhi_sys::LoadOp::Clear, depth),
            };
            slang_rhi_sys::RenderPassDepthStencilAttachment {
                view: texture.default_view().as_ptr(),
                depthLoadOp: load_op,
                depthStoreOp: slang_rhi_sys::StoreOp::Store,
                depthClearValue: clear,
                depthReadOnly: false,
                ..slang_rhi_sys::RenderPassDepthStencilAttachment::default()
            }
        });
        let raw_desc = slang_rhi_sys::RenderPassDesc {
            colorAttachments: colour_attachment
                .as_ref()
                .map_or(ptr::null(), ptr::from_ref),
            colorAttachmentCount: u32::from(colour_attachment.is_some()),
            depthStencilAttachment: depth_attachment.as_ref().map_or(ptr::null(), ptr::from_ref),
        };
        let targets: Vec<_> = [colour, depth]
            .into_iter()
            .flatten()
            .map(|target| (target.texture, target.range))
            .collect();
        // SAFETY: the encoder is live while `self` lives, it is not finished,
        // because `finish` consumes it, no pass of it is open, because every
        // pass ends before its method returns or unwinds, and
        // `attach_resource_table` takes only tables of its device.
        unsafe {
            prepare_pass(
                self.as_non_null(),
                self.recording(),
                &targets,
                Operation::BeginRenderPass,
            )
        }?;
        let encoder: *mut ICommandEncoder = self.as_ptr();
        let pass = guard::call("ICommandEncoder::beginRenderPass", || {
            // SAFETY: `encoder` is live while `self` lives, and no other pass
            // of it is open, because every pass ends before this method
            // returns or unwinds. `raw_desc` names at most one colour and one
            // depth attachment, each a live view of a target of this device
            // that `desc` borrows through the call, of the format and the use
            // that its attachment needs and of one mip level of one layer by
            // the checks above, and
            // slang-rhi copies the attachments and keeps a reference to each
            // view.
            unsafe { ICommandEncoder::beginRenderPass(encoder, &raw const raw_desc) }
        });
        let pass = NonNull::new(pass).ok_or_else(|| Error::null(Operation::BeginRenderPass))?;
        // SAFETY: the pass belongs to the encoder, which `self` keeps alive,
        // and the mutable borrow of `self` keeps every other use of the
        // encoder out until the pass ends inside `run_render_pass`. The
        // targets are the textures of `desc`, which outlive the call.
        unsafe { run_render_pass(pass, device, (colour, depth), self.recording(), f) }
    }
}

/// Runs `f` with the render pass `raw`, and ends the pass after `f` returns
/// or panics.
///
/// # Safety
///
/// `raw` points to the live pass encoder of a render pass that has begun
/// and not ended, whose command encoder stays alive and is not used in any
/// other way until this function returns. `device` is the device of the
/// encoder, `colour` and `depth` describe the live targets of the pass,
/// which stay alive until this function returns, and `recording` is the
/// recording of the encoder. Breaking any of these is undefined behaviour.
unsafe fn run_render_pass<R, E>(
    raw: NonNull<IRenderPassEncoder>,
    device: NonNull<IDevice>,
    (colour, depth): (Option<Target>, Option<Target>),
    recording: &RefCell<Recording>,
    f: impl FnOnce(&mut RenderPassEncoder<'_>) -> std::result::Result<R, E>,
) -> std::result::Result<R, E> {
    let targets = colour
        .into_iter()
        .chain(depth)
        .map(|target| (target.texture, target.range))
        .collect();
    let pass = RenderPassEncoder {
        raw,
        device,
        colour,
        depth,
        pipeline: None,
        heap: HeapUse::None,
        vertex_buffers: Vec::new(),
        index_buffer: None,
        textures: RefCell::new(PassTextures::new(targets)),
        uses: PassUses::default(),
        recording,
        encoder: PhantomData,
    };
    let pass_encoder = raw.as_ptr();
    run_then_end(pass, f, || {
        guard::call("IRenderPassEncoder::end", || {
            // SAFETY: the caller guarantees that the pass is live and open,
            // and `f` has returned, so nothing borrows the pass any longer.
            unsafe { IRenderPassEncoder::end(pass_encoder) }
        });
    })
}

impl RenderPassEncoder<'_> {
    /// Binds `pipeline` for the draws that follow, runs `f`, which sets the
    /// parameters of the program on its root shader object, and returns the
    /// value of `f`.
    ///
    /// The root shader object holds the global parameters of the program and
    /// exists only inside `f`. `f` returns an error of any type that an
    /// [`Error`] of this crate converts into, as the section
    /// [Errors in the closure of a pass](crate#errors-in-the-closure-of-a-pass)
    /// states.
    ///
    /// The pipeline is bound once `f` returns a value. When the bind fails,
    /// or `f` returns an error or panics, no pipeline is bound, not even an
    /// earlier one, and the pass refuses to draw until a later bind succeeds,
    /// so no draw runs with parameters that `f` did not finish setting.
    ///
    /// # Examples
    ///
    /// See the example of [`CommandEncoder::render_pass`].
    ///
    /// # Errors
    ///
    /// Returns the error that `f` returns. Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the pipeline belongs to another
    /// device, and an error of kind
    /// [`ErrorKind::Failed`](crate::ErrorKind::Failed) when slang-rhi returns
    /// no root shader object. `f` does not run in either case. Returns an
    /// error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument)
    /// that names the parameter when `f` returns a value and leaves a
    /// parameter unset that the program needs, as the section
    /// [Unset parameters](crate#unset-parameters) states, and one of the same
    /// kind when the textures and samplers that `f` sets do not go together, as
    /// [`ShaderObject::set_texture`](crate::ShaderObject::set_texture) and
    /// [`ShaderObject::set_sampler`](crate::ShaderObject::set_sampler) state.
    pub fn bind_pipeline<R, E: From<Error>>(
        &mut self,
        pipeline: &RenderPipeline,
        f: impl FnOnce(&mut ShaderObject<'_>) -> std::result::Result<R, E>,
    ) -> std::result::Result<R, E> {
        self.pipeline = None;
        if pipeline.device_ptr() != self.device {
            return Err(Error::invalid(
                Operation::BindRenderPipeline,
                "the pipeline belongs to another device",
            )
            .into());
        }
        let bound = BoundPipeline {
            raw: pipeline.owned(),
            formats: pipeline.formats(),
            streams: pipeline.streams().to_vec(),
        };
        self.bind(bound, pipeline.parameters(), f)
    }

    /// Binds the pipeline of `bound`, a pipeline of the device of the pass,
    /// runs `f` with its root object, and keeps `bound` for the draws only
    /// when `f` returns a value.
    fn bind<R, E: From<Error>>(
        &mut self,
        bound: BoundPipeline,
        parameters: &Parameters,
        f: impl FnOnce(&mut ShaderObject<'_>) -> std::result::Result<R, E>,
    ) -> std::result::Result<R, E> {
        self.pipeline = None;
        let pass = self.raw.as_ptr();
        let pipeline = bound.raw.as_ptr();
        let root = guard::call("IRenderPassEncoder::bindPipeline", || {
            // SAFETY: the pass is live and open while `self` lives, and
            // `pipeline` is a live pipeline of the same device, which `bound`
            // keeps alive. slang-rhi keeps its own reference to the pipeline.
            unsafe { IRenderPassEncoder::bindPipeline(pass, pipeline) }
        });
        // SAFETY: the pass holds the root object until its next
        // `bindPipeline` or until the encoder is freed. `self` stays borrowed
        // mutably until this method returns, so neither happens before the
        // call returns.
        let value = unsafe {
            shader_object::set_parameters(
                root,
                self.device,
                self.pass(),
                parameters,
                Operation::BindRenderPipeline,
                f,
            )
        }?;
        self.pipeline = Some(bound);
        self.heap = parameters.heap();
        Ok(value)
    }

    /// Sets the vertex buffers of the draws that follow, one for each vertex
    /// stream of the bound pipeline, in the order of the streams.
    ///
    /// Each buffer feeds its stream from its start. The pass keeps its own
    /// reference to each buffer.
    ///
    /// The crate does not refuse a vertex buffer that a draw also writes
    /// through a read-write parameter, and the contents that such a draw
    /// reads from the buffer are undefined.
    ///
    /// # Examples
    ///
    /// See the example of [`CommandEncoder::render_pass`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// when there are more than
    /// [`MAX_VERTEX_STREAMS`](crate::MAX_VERTEX_STREAMS) buffers, or when a
    /// buffer belongs to another device, lacks the use
    /// [`BufferUsage::VERTEX_BUFFER`](crate::BufferUsage::VERTEX_BUFFER), or is
    /// a read-write entry of an attached
    /// [`ResourceTable`](crate::ResourceTable).
    /// The buffers of the pass do not change then.
    pub fn set_vertex_buffers(&mut self, buffers: &[&Buffer]) -> Result<()> {
        if buffers.len() > MAX_VERTEX_STREAMS as usize {
            return Err(Error::invalid(
                Operation::SetVertexBuffers,
                format!(
                    "{} vertex buffers are more than the {MAX_VERTEX_STREAMS} of a draw",
                    buffers.len()
                ),
            ));
        }
        for buffer in buffers {
            check_region(
                &Region::of(buffer),
                self.device,
                BufferUsage::VERTEX_BUFFER,
                "the buffer",
                Operation::SetVertexBuffers,
            )?;
            self.check_read(buffer.as_non_null(), Operation::SetVertexBuffers)?;
        }
        self.vertex_buffers = buffers
            .iter()
            .map(|buffer| PassBuffer {
                raw: buffer.owned(),
                size: buffer.size(),
            })
            .collect();
        Ok(())
    }

    /// Sets the index buffer of the draws with indices that follow, which
    /// holds 32-bit indices from its start.
    ///
    /// The pass keeps its own reference to the buffer. The crate does not
    /// read the indices, so an index past the end of a vertex buffer reaches
    /// the device, which reads zeros or values from within the buffer for it,
    /// as Vulkan guarantees with the feature `robustBufferAccess` that
    /// slang-rhi enables and Direct3D 12 guarantees always.
    ///
    /// The crate does not refuse an index buffer that a draw also writes
    /// through a read-write parameter, and the contents that such a draw
    /// reads from the buffer are undefined.
    ///
    /// # Examples
    ///
    /// See the example of [`RenderPassEncoder::draw_indexed`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument)
    /// when the buffer belongs to another device, lacks the use
    /// [`BufferUsage::INDEX_BUFFER`](crate::BufferUsage::INDEX_BUFFER), or is a
    /// read-write entry of an attached
    /// [`ResourceTable`](crate::ResourceTable).
    pub fn set_index_buffer(&mut self, buffer: &Buffer) -> Result<()> {
        check_region(
            &Region::of(buffer),
            self.device,
            BufferUsage::INDEX_BUFFER,
            "the buffer",
            Operation::SetIndexBuffer,
        )?;
        self.check_read(buffer.as_non_null(), Operation::SetIndexBuffer)?;
        self.index_buffer = Some(PassBuffer {
            raw: buffer.owned(),
            size: buffer.size(),
        });
        Ok(())
    }

    /// Draws `instance_count` instances of `vertex_count` vertices with the
    /// bound pipeline, as a list of triangles.
    ///
    /// # Examples
    ///
    /// See the example of [`CommandEncoder::render_pass`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when no pipeline is bound in the pass,
    /// when the colour or depth format of the pipeline differs from that of
    /// the targets of the pass, such as in a pass without a colour target,
    /// when the pass bound a texture with a mip level and a layer that is a
    /// target of the pass, when it bound one mip level of one layer both to a
    /// read-only and to a read-write parameter, or when a vertex stream of the
    /// pipeline has no vertex buffer or one that holds fewer elements than the
    /// vertices, or the instances for a stream that steps for each instance.
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// the pipeline reaches resources through handles and no resource table is
    /// attached to the encoder, or an attached one holds an acceleration
    /// structure.
    pub fn draw(&mut self, vertex_count: u32, instance_count: u32) -> Result<()> {
        self.prepare(Draw::Vertices {
            vertices: vertex_count,
            instances: instance_count,
        })?;
        let args = draw_arguments(vertex_count, instance_count);
        let pass = self.raw.as_ptr();
        guard::call("IRenderPassEncoder::draw", || {
            // SAFETY: the pass is live and open while `self` lives, a pipeline
            // whose formats equal those of the targets is bound, and the
            // render state sets a vertex buffer for each stream that holds the
            // vertices or instances by the checks of `prepare`.
            unsafe { IRenderPassEncoder::draw(pass, &raw const args) }
        });
        Ok(())
    }

    /// Draws `instance_count` instances of the vertices that the first
    /// `index_count` indices of the index buffer name, with the bound
    /// pipeline, as a list of triangles.
    ///
    /// # Examples
    ///
    /// This example draws a square of two triangles from four corners and
    /// six indices into a pass whose pipeline and buffers the caller made:
    ///
    /// ```
    /// use slang_rhi::{Buffer, RenderPassEncoder, RenderPipeline};
    ///
    /// fn square(
    ///     pass: &mut RenderPassEncoder<'_>,
    ///     pipeline: &RenderPipeline,
    ///     corners: &Buffer,
    ///     indices: &Buffer,
    /// ) -> slang_rhi::Result<()> {
    ///     pass.bind_pipeline(pipeline, |_root| slang_rhi::Result::Ok(()))?;
    ///     pass.set_vertex_buffers(&[corners])?;
    ///     pass.set_index_buffer(indices)?;
    ///     pass.draw_indexed(6, 1)
    /// }
    /// # let _ = square;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, in the cases of
    /// [`RenderPassEncoder::draw`], apart from the number of vertices, which
    /// the indices decide, and when no index buffer is set or it holds fewer
    /// than `index_count` indices.
    pub fn draw_indexed(&mut self, index_count: u32, instance_count: u32) -> Result<()> {
        self.prepare(Draw::Indices {
            indices: index_count,
            instances: instance_count,
        })?;
        let args = draw_arguments(index_count, instance_count);
        let pass = self.raw.as_ptr();
        guard::call("IRenderPassEncoder::drawIndexed", || {
            // SAFETY: the pass is live and open while `self` lives, a pipeline
            // whose formats equal those of the targets is bound, and the
            // render state sets a vertex buffer for each stream and an index
            // buffer that holds the indices by the checks of `prepare`.
            unsafe { IRenderPassEncoder::drawIndexed(pass, &raw const args) }
        });
        Ok(())
    }

    /// Returns the pass as its shader objects see it.
    fn pass(&self) -> Pass<'_> {
        Pass::Render {
            textures: &self.textures,
            recording: self.recording,
        }
    }

    /// Checks that no attached resource table holds `buffer`, which draws read
    /// as `operation` states, as a read-write entry.
    fn check_read(&self, buffer: NonNull<IBuffer>, operation: Operation) -> Result<()> {
        self.recording.borrow().attachments().check_buffer(
            buffer,
            Access::ReadOnly,
            "the buffer",
            operation,
        )
    }

    /// Draws once with the bound pipeline, as a list of triangles, with the
    /// arguments that the device reads from `arguments`, starting `offset`
    /// bytes into it.
    ///
    /// The buffer holds a [`DrawArguments`](crate::DrawArguments) there when
    /// the device reaches the draw, so a compute pass can compute what the
    /// draw covers. slang-rhi orders the read after the writes of the commands
    /// before the render pass, except for writes through an address from
    /// [`ShaderObject::set_buffer_address`]. Record a
    /// [`CommandEncoder::global_barrier`] between such writes and the render
    /// pass, because the barrier cannot be recorded inside it.
    ///
    /// `promise` states that the arguments are valid and that no shader of the
    /// render pass uses their buffer, as [`IndirectPromise::new`] describes.
    ///
    /// # Examples
    ///
    /// This function draws the vertices that an earlier pass counted:
    ///
    /// ```
    /// use slang_rhi::{Buffer, IndirectPromise, RenderPassEncoder, RenderPipeline};
    ///
    /// fn draw(
    ///     pass: &mut RenderPassEncoder<'_>,
    ///     pipeline: &RenderPipeline,
    ///     vertices: &Buffer,
    ///     arguments: &Buffer,
    ///     promise: IndirectPromise,
    /// ) -> slang_rhi::Result<()> {
    ///     pass.bind_pipeline(pipeline, |_root| slang_rhi::Result::Ok(()))?;
    ///     pass.set_vertex_buffers(&[vertices])?;
    ///     pass.draw_indirect(arguments, 0, promise)
    /// }
    /// # let _ = draw;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, in the cases of
    /// [`RenderPassEncoder::draw`], apart from the numbers of vertices and
    /// instances, which the arguments decide, and when one of these holds:
    ///
    /// - The argument buffer belongs to another device or does not have the
    ///   use [`BufferUsage::INDIRECT_ARGUMENT`].
    /// - `offset` is not a multiple of 4, or the arguments end past the end of
    ///   the buffer.
    /// - The argument buffer is also a vertex buffer or the index buffer of a
    ///   draw of the pass. After an indirect draw, a later draw of the pass
    ///   also refuses the argument buffer as its vertex or index buffer.
    /// - The argument buffer is a read-write entry of an attached
    ///   [`ResourceTable`](crate::ResourceTable).
    pub fn draw_indirect(
        &mut self,
        arguments: &Buffer,
        offset: u64,
        promise: IndirectPromise,
    ) -> Result<()> {
        let arguments = self.prepare_indirect(
            (arguments.as_non_null(), &Region::of(arguments)),
            offset,
            promise,
            DrawKind::Vertices,
        )?;
        let no_count = slang_rhi_sys::BufferOffsetPair::default();
        let pass = self.raw.as_ptr();
        guard::call("IRenderPassEncoder::drawIndirect", || {
            // SAFETY: the pass is live and open while `self` lives, a pipeline
            // whose formats equal those of the targets is bound, and the render
            // state sets a vertex buffer for each stream by the checks of
            // `prepare_indirect` for a draw of vertices. By those checks,
            // `arguments` also names a live buffer that holds the arguments of
            // one such draw, whose values the promise covers. `no_count` names
            // no buffer, so slang-rhi reads no count. slang-rhi keeps its own
            // reference to the buffer until the command buffer completes.
            unsafe {
                IRenderPassEncoder::drawIndirect(
                    pass,
                    1,
                    &raw const arguments,
                    &raw const no_count,
                );
            }
        });
        Ok(())
    }

    /// Draws once with the bound pipeline and the index buffer, as a list of
    /// triangles, with the arguments that the device reads from `arguments`,
    /// starting `offset` bytes into it.
    ///
    /// The buffer holds a
    /// [`DrawIndexedArguments`](crate::DrawIndexedArguments) there when the
    /// device reaches the draw. slang-rhi orders the read after the writes of
    /// the commands before the render pass, except for writes through an
    /// address from [`ShaderObject::set_buffer_address`]. Record a
    /// [`CommandEncoder::global_barrier`] between such writes and the render
    /// pass, because the barrier cannot be recorded inside it.
    ///
    /// `promise` states that the arguments are valid and that no shader of the
    /// render pass uses their buffer, as [`IndirectPromise::new`] describes.
    ///
    /// # Examples
    ///
    /// See the example of [`RenderPassEncoder::draw_indirect`], which differs
    /// only in the call and the missing index buffer.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`RenderPassEncoder::draw_indirect`], and an
    /// error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when no index buffer is set.
    pub fn draw_indexed_indirect(
        &mut self,
        arguments: &Buffer,
        offset: u64,
        promise: IndirectPromise,
    ) -> Result<()> {
        let arguments = self.prepare_indirect(
            (arguments.as_non_null(), &Region::of(arguments)),
            offset,
            promise,
            DrawKind::Indices,
        )?;
        let no_count = slang_rhi_sys::BufferOffsetPair::default();
        let pass = self.raw.as_ptr();
        guard::call("IRenderPassEncoder::drawIndexedIndirect", || {
            // SAFETY: the pass is live and open while `self` lives, a pipeline
            // whose formats equal those of the targets is bound, and the render
            // state sets a vertex buffer for each stream and an index buffer by
            // the checks of `prepare_indirect` for a draw of indices. By those
            // checks, `arguments` also names a live buffer that holds the
            // arguments of one such draw, whose values the promise covers.
            // `no_count` names no buffer, so slang-rhi reads no count.
            // slang-rhi keeps its own reference to the buffer until the command
            // buffer completes.
            unsafe {
                IRenderPassEncoder::drawIndexedIndirect(
                    pass,
                    1,
                    &raw const arguments,
                    &raw const no_count,
                );
            }
        });
        Ok(())
    }

    /// Checks an indirect draw of the kind `kind` whose arguments lie at
    /// `offset` of the buffer `arguments`, which `region` describes, sets its
    /// render state, and returns the place of the arguments.
    fn prepare_indirect(
        &mut self,
        (arguments, region): (NonNull<IBuffer>, &Region),
        offset: u64,
        promise: IndirectPromise,
        kind: DrawKind,
    ) -> Result<slang_rhi_sys::BufferOffsetPair> {
        let offset = check_arguments(region, self.device, offset, Command::Draw(kind))?;
        let draw = Draw::Indirect(arguments, kind);
        self.check_read(arguments, draw.operation())?;
        self.prepare(draw)?;
        Ok(argument_pair(arguments, offset, promise))
    }

    /// Checks the draw `draw` and sets its render state.
    fn prepare(&mut self, draw: Draw) -> Result<()> {
        let operation = draw.operation();
        let Some(pipeline) = &self.pipeline else {
            return Err(Error::invalid(
                operation,
                "no pipeline is bound in the pass",
            ));
        };
        check_heap_use(self.heap, self.pass(), operation)?;
        check_formats(
            self.colour.map(|target| target.format),
            self.depth.map(|target| target.format),
            pipeline.formats,
            operation,
        )?;
        self.textures.borrow().check_draw(operation)?;
        let sizes: Vec<u64> = self
            .vertex_buffers
            .iter()
            .map(|buffer| buffer.size)
            .collect();
        let (vertices, instances) = match draw {
            Draw::Vertices {
                vertices,
                instances,
            } => (Some(vertices), Some(instances)),
            Draw::Indices { instances, .. } => (None, Some(instances)),
            Draw::Indirect(..) => (None, None),
        };
        check_vertex_buffers(&pipeline.streams, &sizes, vertices, instances, operation)?;
        let index_size = self.index_buffer.as_ref().map(|buffer| buffer.size);
        match draw {
            Draw::Vertices { .. } | Draw::Indirect(_, DrawKind::Vertices) => {}
            Draw::Indices { indices, .. } => {
                check_index_buffer(index_size, Some(indices), operation)?;
            }
            Draw::Indirect(_, DrawKind::Indices) => {
                check_index_buffer(index_size, None, operation)?;
            }
        }
        let size = self.colour.map_or([0, 0], |target| target.size);
        let vertex: Vec<NonNull<IBuffer>> = self
            .vertex_buffers
            .iter()
            .take(pipeline.streams.len())
            .map(|buffer| buffer.raw.as_non_null())
            .collect();
        let index = self
            .index_buffer
            .as_ref()
            .map(|buffer| buffer.raw.as_non_null());
        let state = render_state(size, &vertex, index, operation)?;
        let inputs = vertex.iter().copied().chain(index);
        self.uses.add(inputs, draw.arguments(), operation)?;
        let pass = self.raw.as_ptr();
        guard::call("IRenderPassEncoder::setRenderState", || {
            // SAFETY: the pass is live and open while `self` lives, and
            // `state` names one viewport and one scissor rectangle over the
            // colour target, and live buffers of this device, which the pass
            // keeps alive, with the uses of their roles by the checks of the
            // setters. slang-rhi copies the state and keeps a reference to
            // each buffer.
            unsafe { IRenderPassEncoder::setRenderState(pass, &raw const state) }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::ptr::NonNull;

    use slang_compiler_sys::SlangImageFormat;
    use slang_rhi_sys::{IBuffer, IDevice, ITexture};

    use super::{
        BoundPipeline, ColourLoadOp, DepthLoadOp, Draw, PassBuffer, RenderPassEncoder, Target,
        check_formats, check_index_buffer, check_targets, check_vertex_buffers, colour_attachment,
        holds, render_state, run_render_pass,
    };
    use crate::ErrorKind;
    use crate::buffer::{BufferUsage, MemoryType, Region};
    use crate::error::{Error, Operation};
    use crate::fake::{Event, FakeBuffer, FakeRenderPass, FakeRenderPipeline, Log};
    use crate::format::Format;
    use crate::indirect::{DrawKind, IndirectPromise};
    use crate::owned::Owned;
    use crate::parameters::Parameters;
    use crate::render_pipeline::{InputSlotClass, StreamLayout};
    use crate::shader_object::tests::{PLAIN_2D, bound_texture};
    use crate::shader_object::{
        BindingRange, BoundTexture, RangeKind, ShaderObject, ShaderOffset, TextureType,
    };
    use crate::texture::{TextureDimension, TextureUsage};
    use crate::texture_access::{PassTextures, Subresources, TextureAccess};

    fn device(address: usize) -> NonNull<IDevice> {
        NonNull::new(std::ptr::without_provenance_mut(address)).expect("non-zero")
    }

    fn texture(address: usize) -> NonNull<ITexture> {
        NonNull::new(std::ptr::without_provenance_mut(address)).expect("non-zero")
    }

    const WHOLE: Subresources = Subresources {
        mip: 0,
        mip_count: 1,
        layer: 0,
        layer_count: 1,
    };

    fn colour(size: [u32; 2]) -> Target {
        Target {
            texture: texture(64),
            format: Format::Rgba8Unorm,
            usage: TextureUsage::RENDER_TARGET | TextureUsage::COPY_SOURCE,
            dimension: TextureDimension::D2,
            range: WHOLE,
            whole: true,
            size,
        }
    }

    fn depth(size: [u32; 2]) -> Target {
        Target {
            texture: texture(128),
            format: Format::D32Float,
            usage: TextureUsage::DEPTH_STENCIL,
            dimension: TextureDimension::D2,
            range: WHOLE,
            whole: true,
            size,
        }
    }

    fn assert_send_sync<T: Send + Sync + 'static>() {}

    #[test]
    fn the_load_operations_of_render_passes_are_send_and_sync() {
        assert_send_sync::<ColourLoadOp>();
        assert_send_sync::<DepthLoadOp>();
    }

    #[test]
    fn colour_attachment_writes_every_field_and_stores_the_target() {
        let view = NonNull::new(std::ptr::without_provenance_mut(32)).expect("non-zero");
        let cleared = colour_attachment(view, ColourLoadOp::Clear([0.25, 0.5, 0.75, 1.0]));
        assert_eq!(cleared.view, view.as_ptr());
        assert!(cleared.resolveTarget.is_null());
        assert_eq!(cleared.loadOp, slang_rhi_sys::LoadOp::Clear);
        assert_eq!(cleared.storeOp, slang_rhi_sys::StoreOp::Store);
        assert_eq!(
            cleared.clearValue.map(f32::to_bits),
            [0.25_f32, 0.5, 0.75, 1.0].map(f32::to_bits)
        );
        let loaded = colour_attachment(view, ColourLoadOp::Load);
        assert_eq!(loaded.loadOp, slang_rhi_sys::LoadOp::Load);
        assert_eq!(loaded.storeOp, slang_rhi_sys::StoreOp::Store);
        assert_eq!(loaded.clearValue.map(f32::to_bits), [0.0_f32.to_bits(); 4]);
    }

    #[test]
    fn check_targets_accepts_a_colour_target_a_depth_target_or_both() {
        check_targets(Some(colour([4, 4])), None, None).expect("colour alone");
        check_targets(None, Some(depth([4, 4])), Some(DepthLoadOp::Clear(0.0)))
            .expect("depth alone");
        check_targets(
            Some(colour([4, 4])),
            Some(depth([4, 4])),
            Some(DepthLoadOp::Clear(1.0)),
        )
        .expect("both");
        check_targets(
            Some(colour([4, 4])),
            Some(depth([4, 4])),
            Some(DepthLoadOp::Load),
        )
        .expect("a loaded depth");
        let layer = Target {
            dimension: TextureDimension::D2Array,
            range: Subresources {
                mip: 2,
                layer: 3,
                ..WHOLE
            },
            whole: false,
            ..colour([4, 4])
        };
        check_targets(Some(layer), None, None).expect("one mip level of one layer");
    }

    #[test]
    fn check_targets_refuses_each_target_that_breaks_a_rule() {
        let no_use = Target {
            usage: TextureUsage::COPY_SOURCE,
            ..colour([4, 4])
        };
        let depth_as_colour = Target {
            format: Format::D32Float,
            ..colour([4, 4])
        };
        let colour_as_depth = Target {
            format: Format::Rgba8Unorm,
            ..depth([4, 4])
        };
        let depth_without_use = Target {
            usage: TextureUsage::COPY_SOURCE,
            ..depth([4, 4])
        };
        let ranged = |mip_count, layer_count| Target {
            range: Subresources {
                mip_count,
                layer_count,
                ..WHOLE
            },
            whole: false,
            ..colour([4, 4])
        };
        let whole_array = Target {
            dimension: TextureDimension::D2Array,
            ..colour([4, 4])
        };
        let cases = [
            (Some(ranged(2, 1)), None, None),
            (Some(ranged(1, 2)), None, None),
            (Some(whole_array), None, None),
            (Some(no_use), None, None),
            (Some(depth_as_colour), None, None),
            (None, Some(colour_as_depth), None),
            (None, Some(depth_without_use), None),
            (Some(colour([4, 4])), Some(depth([4, 2])), None),
            (None, Some(depth([4, 4])), Some(DepthLoadOp::Clear(1.5))),
            (None, Some(depth([4, 4])), Some(DepthLoadOp::Clear(-0.5))),
            (
                None,
                Some(depth([4, 4])),
                Some(DepthLoadOp::Clear(f32::NAN)),
            ),
        ];
        for (colour, depth, load) in cases {
            let error = check_targets(colour, depth, load).expect_err("refused");
            assert_eq!(
                error.kind(),
                ErrorKind::InvalidArgument,
                "{colour:?} {depth:?} {load:?}"
            );
            assert_eq!(error.operation(), Operation::BeginRenderPass);
        }
    }

    #[test]
    fn check_formats_requires_the_formats_of_the_pass() {
        let operation = Operation::Draw;
        check_formats(
            Some(Format::Rgba8Unorm),
            None,
            (Format::Rgba8Unorm, None),
            operation,
        )
        .expect("equal");
        check_formats(
            Some(Format::Rgba8Unorm),
            Some(Format::D32Float),
            (Format::Rgba8Unorm, Some(Format::D32Float)),
            operation,
        )
        .expect("equal with depth");
        for (colour, depth, pipeline) in [
            (
                Some(Format::Rgba8UnormSrgb),
                None,
                (Format::Rgba8Unorm, None),
            ),
            (
                None,
                Some(Format::D32Float),
                (Format::Rgba8Unorm, Some(Format::D32Float)),
            ),
            (
                Some(Format::Rgba8Unorm),
                Some(Format::D32Float),
                (Format::Rgba8Unorm, None),
            ),
            (
                Some(Format::Rgba8Unorm),
                None,
                (Format::Rgba8Unorm, Some(Format::D32Float)),
            ),
        ] {
            let error = check_formats(colour, depth, pipeline, operation).expect_err("refused");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::Draw);
        }
    }

    #[test]
    fn holds_counts_the_last_attribute_and_not_the_last_stride() {
        assert!(holds(0, 0, 16, 16));
        assert!(holds(12, 3, 4, 4));
        assert!(!holds(11, 3, 4, 4));
        assert!(holds(20, 2, 12, 8));
        assert!(!holds(19, 2, 12, 8));
        assert!(holds(16, u32::MAX, 0, 16));
        assert!(!holds(15, 1, 0, 16));
        assert!(holds(u64::MAX, u32::MAX, u32::MAX, u32::MAX));
        assert!(!holds(1 << 40, u32::MAX, u32::MAX, u32::MAX));
    }

    const STREAMS: [StreamLayout; 2] = [
        StreamLayout {
            stride: 8,
            slot_class: InputSlotClass::PerVertex,
            attribute_size: 8,
        },
        StreamLayout {
            stride: 16,
            slot_class: InputSlotClass::PerInstance,
            attribute_size: 16,
        },
    ];

    #[test]
    fn check_vertex_buffers_counts_vertices_and_instances_by_the_step_of_each_stream() {
        let operation = Operation::DrawIndirect;
        check_vertex_buffers(&STREAMS, &[24, 32], Some(3), Some(2), operation).expect("both fit");
        check_vertex_buffers(&STREAMS, &[0, 32], None, Some(2), operation)
            .expect("indices decide the vertices");
        check_vertex_buffers(&STREAMS, &[0, 0], None, None, operation)
            .expect("the arguments decide both");
        check_vertex_buffers(&[], &[], Some(3), Some(1), operation).expect("no stream");
        for (sizes, vertices, instances) in [
            (&[24][..], None, None),
            (&[23, 32][..], Some(3), Some(2)),
            (&[24, 31][..], Some(3), Some(2)),
            (&[24, 32][..], None, Some(3)),
        ] {
            let error = check_vertex_buffers(&STREAMS, sizes, vertices, instances, operation)
                .expect_err("refused");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{sizes:?}");
            assert_eq!(error.operation(), operation);
        }
    }

    #[test]
    fn check_index_buffer_requires_a_buffer_that_holds_the_indices() {
        let operation = Operation::DrawIndexedIndirect;
        check_index_buffer(Some(24), Some(6), operation).expect("it fits");
        check_index_buffer(Some(0), Some(0), operation).expect("no index");
        check_index_buffer(Some(0), None, operation).expect("the arguments decide the count");
        for (size, count) in [(None, Some(3)), (None, None), (Some(23), Some(6))] {
            let error = check_index_buffer(size, count, operation).expect_err("refused");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), operation);
        }
    }

    #[test]
    fn render_state_covers_the_target_with_one_viewport_and_one_scissor() {
        let log = Log::new();
        let vertices = FakeBuffer::create(&log, "vertices");
        let indices = FakeBuffer::create(&log, "indices");
        let operation = Operation::Draw;
        let state =
            render_state([640, 480], &[vertices], Some(indices), operation).expect("it fits");
        assert_eq!(state.viewportCount, 1);
        let viewport = state.viewports[0];
        assert_eq!(
            [
                viewport.originX,
                viewport.originY,
                viewport.extentX,
                viewport.extentY,
                viewport.minZ,
                viewport.maxZ
            ]
            .map(f32::to_bits),
            [0.0_f32, 0.0, 640.0, 480.0, 0.0, 1.0].map(f32::to_bits)
        );
        assert_eq!(state.scissorRectCount, 1);
        let scissor = state.scissorRects[0];
        assert_eq!(
            (scissor.minX, scissor.minY, scissor.maxX, scissor.maxY),
            (0, 0, 640, 480)
        );
        assert_eq!(state.vertexBufferCount, 1);
        assert_eq!(state.vertexBuffers[0].buffer, vertices.as_ptr());
        assert_eq!(state.vertexBuffers[0].offset, 0);
        assert_eq!(state.indexBuffer.buffer, indices.as_ptr());
        assert_eq!(state.indexFormat, slang_rhi_sys::IndexFormat::Uint32);
        let without = render_state([1, 1], &[], None, operation).expect("it fits");
        assert!(without.indexBuffer.buffer.is_null());
        assert_eq!(without.vertexBufferCount, 0);
        let error = render_state([65536, 1], &[], None, operation).expect_err("too large");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        // SAFETY: the test owns the reference of `create` of each fake and
        // releases each once.
        unsafe { FakeBuffer::release_raw(vertices) };
        // SAFETY: as above.
        unsafe { FakeBuffer::release_raw(indices) };
    }

    /// Runs `f` in a render pass on the fake pass `raw` with a colour target
    /// of 4 by 4 texels.
    fn with_pass<R>(
        raw: NonNull<slang_rhi_sys::IRenderPassEncoder>,
        f: impl FnOnce(&mut RenderPassEncoder<'_>) -> crate::Result<R>,
    ) -> crate::Result<R> {
        // SAFETY: the fake pass lives until the test releases it, nothing
        // else uses it during the call, and the targets are never
        // dereferenced.
        unsafe {
            run_render_pass(
                raw,
                device(8),
                (Some(colour([4, 4])), None),
                &RefCell::default(),
                f,
            )
        }
    }

    #[test]
    fn run_render_pass_ends_the_pass_after_the_closure_returns_or_fails() {
        let log = Log::new();
        let pass = FakeRenderPass::create(&log, "pass");
        assert_eq!(with_pass(pass, |_| Ok(5)).expect("the closure succeeds"), 5);
        let error = with_pass::<()>(pass, |_| {
            Err(Error::invalid(Operation::Draw, "a failure of the closure"))
        })
        .expect_err("the closure fails");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(
            log.events(),
            [Event::call("pass", "end"), Event::call("pass", "end")]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeRenderPass::release_raw(pass) };
    }

    fn bound(log: &Log, streams: &[StreamLayout]) -> BoundPipeline {
        let raw = FakeRenderPipeline::create(log, "pipeline");
        BoundPipeline {
            // SAFETY: the new fake pipeline carries one reference, which
            // `adopt` takes.
            raw: unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null"),
            formats: (Format::Rgba8Unorm, None),
            streams: streams.to_vec(),
        }
    }

    fn pass_buffer(log: &Log, name: &'static str, size: u64) -> PassBuffer {
        let raw = FakeBuffer::create(log, name);
        PassBuffer {
            // SAFETY: the new fake buffer carries one reference, which
            // `adopt` takes.
            raw: unsafe { Owned::<IBuffer>::adopt(raw.as_ptr()) }.expect("non-null"),
            size,
        }
    }

    #[test]
    fn a_draw_sets_the_render_state_and_then_draws_with_the_counts() {
        let log = Log::new();
        let pass = FakeRenderPass::create(&log, "pass");
        let stream = [STREAMS[0]];
        with_pass(pass, |pass| {
            pass.bind(bound(&log, &stream), &Parameters::default(), |_root| {
                crate::Result::Ok(())
            })?;
            pass.vertex_buffers = vec![pass_buffer(&log, "vertices", 24)];
            pass.draw(3, 2)?;
            pass.index_buffer = Some(pass_buffer(&log, "indices", 24));
            pass.draw_indexed(6, 1)
        })
        .expect("both draws are recorded");
        let events: Vec<Event> = log
            .events()
            .into_iter()
            .filter(|event| {
                !matches!(
                    event,
                    Event::AddRef { .. } | Event::Release { .. } | Event::Freed { .. }
                )
            })
            .collect();
        assert_eq!(
            events,
            [
                Event::bind_render_pipeline("pass", "pipeline"),
                Event::render_state("pass", [4.0, 4.0], &["vertices"], None),
                Event::draw("pass", false, 3, 2),
                Event::render_state("pass", [4.0, 4.0], &["vertices"], Some("indices")),
                Event::draw("pass", true, 6, 1),
                Event::call("pass", "end"),
            ]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeRenderPass::release_raw(pass) };
    }

    #[test]
    fn a_draw_without_a_pipeline_or_buffers_or_after_a_failed_bind_fails_before_any_call() {
        let log = Log::new();
        let pass = FakeRenderPass::create(&log, "pass");
        let stream = [STREAMS[0]];
        let errors = with_pass(pass, |pass| {
            let unbound = pass.draw(3, 1).expect_err("nothing is bound");
            pass.bind(bound(&log, &stream), &Parameters::default(), |_root| {
                crate::Result::Ok(())
            })?;
            let missing = pass.draw(3, 1).expect_err("no vertex buffer");
            pass.vertex_buffers = vec![pass_buffer(&log, "vertices", 16)];
            let short = pass.draw(3, 1).expect_err("the buffer is too short");
            let no_index = pass.draw_indexed(3, 1).expect_err("no index buffer");
            FakeRenderPass::answer_binds_with_null(pass.raw);
            pass.bind(bound(&log, &stream), &Parameters::default(), |_root| {
                crate::Result::Ok(())
            })
            .expect_err("the fake returns no root object");
            let after = pass.draw(2, 1).expect_err("the last bind failed");
            Ok([unbound, missing, short, no_index, after].map(|error| error.kind()))
        })
        .expect("the closure returns the errors");
        assert_eq!(errors, [ErrorKind::InvalidArgument; 5]);
        let calls: Vec<Event> = log
            .events()
            .into_iter()
            .filter(|event| {
                matches!(
                    event,
                    Event::Call { .. } | Event::Draw { .. } | Event::RenderState { .. }
                )
            })
            .collect();
        assert_eq!(calls, [Event::call("pass", "end")]);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeRenderPass::release_raw(pass) };
    }

    #[test]
    fn an_indirect_draw_without_a_pipeline_or_its_buffers_is_refused_before_any_call() {
        let log = Log::new();
        let pass = FakeRenderPass::create(&log, "pass");
        let arguments = FakeBuffer::create(&log, "arguments");
        let stream = [STREAMS[0]];
        for (draw, operation) in [
            (
                Draw::Indirect(arguments, DrawKind::Vertices),
                Operation::DrawIndirect,
            ),
            (
                Draw::Indirect(arguments, DrawKind::Indices),
                Operation::DrawIndexedIndirect,
            ),
        ] {
            let errors = with_pass(pass, |pass| {
                let unbound = pass.prepare(draw).expect_err("nothing is bound");
                pass.bind(bound(&log, &stream), &Parameters::default(), |_root| {
                    crate::Result::Ok(())
                })?;
                let missing = pass.prepare(draw).expect_err("no vertex buffer");
                pass.vertex_buffers = vec![pass_buffer(&log, "vertices", 0)];
                let targets = vec![(texture(64), WHOLE)];
                let unused = pass.textures.replace(PassTextures::new(targets));
                pass.textures.borrow_mut().extend(&[TextureAccess {
                    texture: texture(64),
                    range: WHOLE,
                    writes: false,
                    filterable: true,
                    depth: false,
                }]);
                let sampled = pass.prepare(draw).expect_err("the target is sampled");
                pass.textures.replace(unused);
                if operation == Operation::DrawIndexedIndirect {
                    let no_index = pass.prepare(draw).expect_err("no index buffer");
                    assert_eq!(no_index.kind(), ErrorKind::InvalidArgument);
                    assert_eq!(no_index.operation(), operation);
                    pass.index_buffer = Some(pass_buffer(&log, "indices", 0));
                }
                pass.prepare(draw)?;
                Ok([unbound, missing, sampled])
            })
            .expect("the closure returns the errors");
            for error in errors {
                assert_eq!(error.kind(), ErrorKind::InvalidArgument);
                assert_eq!(error.operation(), operation);
            }
        }
        let states: Vec<Event> = log
            .events()
            .into_iter()
            .filter(|event| matches!(event, Event::RenderState { .. }))
            .collect();
        assert_eq!(
            states,
            [
                Event::render_state("pass", [4.0, 4.0], &["vertices"], None),
                Event::render_state("pass", [4.0, 4.0], &["vertices"], Some("indices")),
            ]
        );
        // SAFETY: the test owns the reference of `create` of each fake and
        // releases each once.
        unsafe { FakeRenderPass::release_raw(pass) };
        // SAFETY: as above.
        unsafe { FakeBuffer::release_raw(arguments) };
    }

    #[test]
    fn the_kind_of_an_indirect_draw_decides_the_size_of_its_arguments_and_its_buffers() {
        let log = Log::new();
        let pass = FakeRenderPass::create(&log, "pass");
        let arguments = FakeBuffer::create(&log, "arguments");
        let region = Region {
            device: device(8),
            size: 20,
            usage: BufferUsage::INDIRECT_ARGUMENT,
            memory: MemoryType::DeviceLocal,
        };
        // SAFETY: the promise reaches only the fake pass, and no device reads
        // the arguments.
        let promise = unsafe { IndirectPromise::new() };
        with_pass(pass, |pass| {
            pass.bind(bound(&log, &[]), &Parameters::default(), |_root| {
                crate::Result::Ok(())
            })?;
            let source = (arguments, &region);
            let place = pass.prepare_indirect(source, 4, promise, DrawKind::Vertices)?;
            assert_eq!((place.buffer, place.offset), (arguments.as_ptr(), 4));
            let no_index = pass
                .prepare_indirect(source, 0, promise, DrawKind::Indices)
                .expect_err("no index buffer");
            pass.index_buffer = Some(pass_buffer(&log, "indices", 0));
            let too_short = pass
                .prepare_indirect(source, 4, promise, DrawKind::Indices)
                .expect_err("the arguments end past the buffer");
            for error in [no_index, too_short] {
                assert_eq!(error.kind(), ErrorKind::InvalidArgument);
                assert_eq!(error.operation(), Operation::DrawIndexedIndirect);
            }
            let place = pass.prepare_indirect(source, 0, promise, DrawKind::Indices)?;
            assert_eq!((place.buffer, place.offset), (arguments.as_ptr(), 0));
            Ok(())
        })
        .expect("the closure returns a value");
        // SAFETY: the test owns the reference of `create` of each fake and
        // releases each once.
        unsafe { FakeRenderPass::release_raw(pass) };
        // SAFETY: as above.
        unsafe { FakeBuffer::release_raw(arguments) };
    }

    #[test]
    fn a_bind_that_leaves_a_parameter_unset_fails_and_the_pass_refuses_to_draw() {
        let log = Log::new();
        let pass = FakeRenderPass::create(&log, "pass");
        let parameters = Parameters::fake(false, &[(0, 1, "`colours`")], 64);
        with_pass(pass, |pass| {
            pass.bind(bound(&log, &[]), &Parameters::default(), |_root| {
                crate::Result::Ok(())
            })?;
            let error = pass
                .bind(bound(&log, &[]), &parameters, |_root| crate::Result::Ok(()))
                .expect_err("a parameter is missing");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::BindRenderPipeline);
            assert!(
                error.to_string().contains("the parameter `colours`"),
                "{error}"
            );
            pass.draw(3, 1).expect_err("nothing is bound");
            Ok(())
        })
        .expect("the closure returns a value");
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeRenderPass::release_raw(pass) };
    }

    #[test]
    fn a_closure_that_fails_or_panics_in_a_bind_leaves_the_draw_refused_until_the_next_bind() {
        let log = Log::new();
        let pass = FakeRenderPass::create(&log, "pass");
        let errors = with_pass(pass, |pass| {
            pass.bind(bound(&log, &[]), &Parameters::default(), |_root| {
                crate::Result::Ok(())
            })?;
            let failure = pass
                .bind(
                    bound(&log, &[]),
                    &Parameters::default(),
                    |_root| -> crate::Result<()> {
                        Err(Error::invalid(Operation::SetData, "a failure"))
                    },
                )
                .expect_err("the closure fails");
            let after_error = pass.draw(3, 1).expect_err("the bind failed");
            pass.bind(bound(&log, &[]), &Parameters::default(), |_root| {
                crate::Result::Ok(())
            })?;
            pass.draw(3, 1)?;
            catch_unwind(AssertUnwindSafe(|| {
                pass.bind(
                    bound(&log, &[]),
                    &Parameters::default(),
                    |_root| -> crate::Result<()> {
                        std::panic::resume_unwind(Box::new("a panic of the closure"))
                    },
                )
            }))
            .expect_err("the panic continues");
            let after_panic = pass.draw(3, 1).expect_err("the bind panicked");
            Ok([failure, after_error, after_panic].map(|error| error.operation()))
        })
        .expect("the closure returns the errors");
        assert_eq!(
            errors,
            [Operation::SetData, Operation::Draw, Operation::Draw]
        );
        let draws = log
            .events()
            .into_iter()
            .filter(|event| matches!(event, Event::Draw { .. }))
            .count();
        assert_eq!(draws, 1);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeRenderPass::release_raw(pass) };
    }

    #[test]
    fn a_texture_bound_on_a_root_object_stays_recorded_after_a_rebind_and_a_draw_refuses_it_as_the_target()
     {
        let log = Log::new();
        let pass = FakeRenderPass::create(&log, "pass");
        let view = FakeBuffer::create(&log, "view");
        let range = BindingRange {
            binding_count: 1,
            kind: RangeKind::ReadOnlyTexture(PLAIN_2D),
            uniform_offset: Some(0),
        };
        let error = with_pass(pass, |pass| {
            pass.bind(bound(&log, &[]), &Parameters::default(), |root| {
                root.bind_texture(
                    ShaderOffset::new(0, 0, 0, 1),
                    Some(range),
                    BoundTexture {
                        texture: texture(64),
                        view: view.cast(),
                        ..bound_texture(TextureUsage::SHADER_RESOURCE)
                    },
                    &|| None,
                )
            })?;
            pass.bind(bound(&log, &[]), &Parameters::default(), |_root| {
                crate::Result::Ok(())
            })?;
            pass.draw(3, 1)
        })
        .expect_err("the target is sampled");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.operation(), Operation::Draw);
        let events: Vec<Event> = log
            .events()
            .into_iter()
            .filter(|event| {
                !matches!(
                    event,
                    Event::AddRef { .. } | Event::Release { .. } | Event::Freed { .. }
                )
            })
            .collect();
        assert_eq!(
            events,
            [
                Event::bind_render_pipeline("pass", "pipeline"),
                Event::set_binding("root", (0, 0, 0), "view", 2),
                Event::bind_render_pipeline("pass", "pipeline"),
                Event::call("pass", "end"),
            ]
        );
        assert!(
            log.events().contains(&Event::freed("root")),
            "the second bind frees the first root object"
        );
        // SAFETY: the test owns the reference of `create` of each fake and
        // releases each once. The pass releases its root object, which
        // releases the view, when the pass is freed.
        unsafe { FakeRenderPass::release_raw(pass) };
        // SAFETY: as above.
        unsafe { FakeBuffer::release_raw(view) };
    }

    #[test]
    fn a_pipeline_that_reads_the_heap_draws_nothing_without_an_attached_table() {
        let log = Log::new();
        let pass = FakeRenderPass::create(&log, "pass");
        let error = with_pass(pass, |pass| {
            let heap = Parameters::default().with_heap(&[]);
            pass.bind(bound(&log, &[]), &heap, |_root| crate::Result::Ok(()))?;
            pass.draw(3, 1)
        })
        .expect_err("no table is attached");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.operation(), Operation::Draw);
        assert!(
            error.to_string().contains("no resource table is attached"),
            "{error}"
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeRenderPass::release_raw(pass) };
    }

    #[test]
    fn a_pipeline_that_reads_the_heap_draws_nothing_indirectly_without_an_attached_table() {
        with_indirect_pass(|pass| {
            let heap = Parameters::default().with_heap(&[]);
            let pipeline = bound(pass.log, &[]);
            pass.pass
                .bind(pipeline, &heap, |_root| crate::Result::Ok(()))
                .expect("the bind needs no table");
            pass.assert_draws_refused("no resource table is attached");
        });
    }

    #[test]
    fn a_draw_ignores_a_texture_that_the_bind_replaced_or_that_a_failed_bind_set() {
        let log = Log::new();
        let pass = FakeRenderPass::create(&log, "pass");
        let view = FakeBuffer::create(&log, "view");
        let set = |root: &mut ShaderObject<'_>, address, writes| {
            let (kind, usage) = if writes {
                (
                    RangeKind::MutableTexture(PLAIN_2D),
                    TextureUsage::UNORDERED_ACCESS,
                )
            } else {
                (
                    RangeKind::ReadOnlyTexture(PLAIN_2D),
                    TextureUsage::SHADER_RESOURCE,
                )
            };
            root.bind_texture(
                ShaderOffset::new(0, 0, 0, 1),
                Some(BindingRange {
                    binding_count: 1,
                    kind,
                    uniform_offset: Some(0),
                }),
                BoundTexture {
                    texture: texture(address),
                    view: view.cast(),
                    ..bound_texture(usage)
                },
                &|| None,
            )
        };
        with_pass(pass, |pass| {
            let parameters = Parameters::default();
            pass.bind(bound(&log, &[]), &parameters, |root| {
                set(root, 64, false)?;
                set(root, 256, false)?;
                set(root, 1024, false)
            })?;
            pass.draw(3, 1)?;
            pass.bind(bound(&log, &[]), &parameters, |root| -> crate::Result<()> {
                set(root, 64, false)?;
                Err(Error::invalid(Operation::SetData, "a failure"))
            })
            .expect_err("the closure fails");
            let unset = Parameters::fake(false, &[(0, 1, "`colours`")], 64);
            pass.bind(bound(&log, &[]), &unset, |root| set(root, 512, false))
                .expect_err("a parameter is missing");
            for address in [256, 512] {
                pass.bind(bound(&log, &[]), &parameters, |root| {
                    set(root, address, true)
                })?;
                pass.draw(3, 1)?;
            }
            pass.bind(bound(&log, &[]), &parameters, |root| set(root, 1024, true))?;
            let error = pass.draw(3, 1).expect_err("one bind reads and one writes");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::Draw);
            Ok(())
        })
        .expect("the draws are valid");
        // SAFETY: the test owns the reference of `create` of each fake and
        // releases each once. The pass releases its root object, which
        // releases the view, when the pass is freed.
        unsafe { FakeRenderPass::release_raw(pass) };
        // SAFETY: as above.
        unsafe { FakeBuffer::release_raw(view) };
    }

    #[test]
    fn a_bind_and_a_draw_accept_two_layers_of_one_mip_level_for_two_uses() {
        let log = Log::new();
        let pass = FakeRenderPass::create(&log, "pass");
        let view = FakeBuffer::create(&log, "view");
        let set = |root: &mut ShaderObject<'_>, index, (address, layer), writes| {
            let (kind, usage) = if writes {
                (
                    RangeKind::MutableTexture(PLAIN_2D),
                    TextureUsage::UNORDERED_ACCESS,
                )
            } else {
                (
                    RangeKind::ReadOnlyTexture(PLAIN_2D),
                    TextureUsage::SHADER_RESOURCE,
                )
            };
            root.bind_texture(
                ShaderOffset::new(0, 0, index, 1),
                Some(BindingRange {
                    binding_count: 1,
                    kind,
                    uniform_offset: Some(0),
                }),
                BoundTexture {
                    texture: texture(address),
                    view: view.cast(),
                    range: Subresources { layer, ..WHOLE },
                    ..bound_texture(usage)
                },
                &|| None,
            )
        };
        with_pass(pass, |pass| {
            let parameters = Parameters::default();
            pass.bind(bound(&log, &[]), &parameters, |root| {
                set(root, 0, (256, 0), false)?;
                set(root, 1, (256, 1), true)?;
                set(root, 2, (64, 1), false)
            })?;
            pass.draw(3, 1)?;
            let error = pass
                .bind(bound(&log, &[]), &parameters, |root| {
                    set(root, 0, (256, 1), false)?;
                    set(root, 1, (256, 1), true)
                })
                .expect_err("one layer is read and written");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::BindRenderPipeline);
            pass.bind(bound(&log, &[]), &parameters, |root| {
                set(root, 0, (64, 0), false)
            })?;
            let error = pass.draw(3, 1).expect_err("the layer is the target");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::Draw);
            Ok(())
        })
        .expect("the layers differ");
        // SAFETY: the test owns the reference of `create` of each fake and
        // releases each once. The pass releases its root object, which
        // releases the view, when the pass is freed.
        unsafe { FakeRenderPass::release_raw(pass) };
        // SAFETY: as above.
        unsafe { FakeBuffer::release_raw(view) };
    }

    #[test]
    fn a_draw_refuses_the_depth_target_as_a_bound_texture_with_or_without_a_colour_target() {
        let log = Log::new();
        let pass = FakeRenderPass::create(&log, "pass");
        let sampled = |address| TextureAccess {
            texture: texture(address),
            range: WHOLE,
            writes: false,
            filterable: false,
            depth: true,
        };
        let assert_refused = |result: crate::Result<()>| {
            let error = result.expect_err("the target is sampled");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::Draw);
            assert!(
                error.to_string().contains("also a target of the pass"),
                "{error}"
            );
        };
        for colour in [None, Some(colour([4, 4]))] {
            // SAFETY: the fake pass lives until the test releases it, nothing
            // else uses it during the call, and the targets are never
            // dereferenced.
            let result = unsafe {
                run_render_pass(
                    pass,
                    device(8),
                    (colour, Some(depth([4, 4]))),
                    &RefCell::default(),
                    |pass| {
                        pass.textures.borrow_mut().extend(&[sampled(256)]);
                        pass.textures.borrow().check_draw(Operation::Draw)?;
                        pass.textures.borrow_mut().extend(&[sampled(128)]);
                        assert_refused(pass.textures.borrow().check_draw(Operation::Draw));
                        if colour.is_some() {
                            let formats = (Format::Rgba8Unorm, Some(Format::D32Float));
                            pass.pipeline = Some(BoundPipeline {
                                formats,
                                ..bound(&log, &[])
                            });
                            assert_refused(pass.draw(3, 1));
                        }
                        crate::Result::Ok(())
                    },
                )
            };
            result.expect("the closure succeeds");
        }
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeRenderPass::release_raw(pass) };
    }

    #[test]
    fn a_draw_refuses_a_target_that_a_shader_object_of_the_pass_bound() {
        let log = Log::new();
        let pass = FakeRenderPass::create(&log, "pass");
        let error = with_pass(pass, |pass| {
            pass.bind(bound(&log, &[]), &Parameters::default(), |_root| {
                crate::Result::Ok(())
            })?;
            let access = |address, mip, writes| TextureAccess {
                texture: texture(address),
                range: Subresources { mip, ..WHOLE },
                writes,
                filterable: true,
                depth: false,
            };
            pass.textures.borrow_mut().extend(&[access(64, 1, false)]);
            pass.draw(3, 1).expect("another mip level of the target");
            pass.textures.borrow_mut().extend(&[access(256, 0, false)]);
            pass.textures.borrow_mut().extend(&[access(256, 0, true)]);
            let conflict = pass.draw(3, 1).expect_err("one is read and written");
            assert_eq!(conflict.operation(), Operation::Draw);
            pass.textures.borrow_mut().extend(&[access(64, 0, false)]);
            let error = pass.draw(3, 1).expect_err("the target is sampled");
            assert!(
                error.to_string().contains("also a target of the pass"),
                "{error}"
            );
            Err::<(), _>(error)
        })
        .expect_err("the target is sampled");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.operation(), Operation::Draw);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeRenderPass::release_raw(pass) };
    }

    /// A pass on fakes with an index buffer, in which a test binds textures and
    /// prepares indirect draws of both kinds.
    struct IndirectPass<'p, 'e> {
        pass: &'p mut RenderPassEncoder<'e>,
        log: &'p Log,
        view: NonNull<IBuffer>,
        arguments: NonNull<IBuffer>,
    }

    impl IndirectPass<'_, '_> {
        /// Binds a pipeline with `textures`, one for each binding range.
        fn bind(&mut self, textures: &[(RangeKind, BoundTexture)]) -> crate::Result<()> {
            let view = self.view.cast();
            self.pass
                .bind(bound(self.log, &[]), &Parameters::default(), |root| {
                    for (index, (kind, texture)) in (0..).zip(textures) {
                        root.bind_texture(
                            ShaderOffset::new(0, 0, index, 1),
                            Some(BindingRange {
                                binding_count: 1,
                                kind: *kind,
                                uniform_offset: Some(0),
                            }),
                            BoundTexture { view, ..*texture },
                            &|| Some(String::from("image")),
                        )?;
                    }
                    Ok(())
                })
        }

        /// Prepares an indirect draw of each kind and returns the number of
        /// render states that reached the native pass.
        fn draw(&mut self, check: impl Fn(crate::Result<()>, Operation)) -> usize {
            let states = || {
                let events = self.log.events();
                events
                    .iter()
                    .filter(|event| matches!(event, Event::RenderState { .. }))
                    .count()
            };
            let before = states();
            let region = Region {
                device: device(8),
                size: 20,
                usage: BufferUsage::INDIRECT_ARGUMENT,
                memory: MemoryType::DeviceLocal,
            };
            // SAFETY: the promise reaches only the fake pass, and no device
            // reads the arguments.
            let promise = unsafe { IndirectPromise::new() };
            for (kind, operation) in [
                (DrawKind::Vertices, Operation::DrawIndirect),
                (DrawKind::Indices, Operation::DrawIndexedIndirect),
            ] {
                let source = (self.arguments, &region);
                let result = self.pass.prepare_indirect(source, 0, promise, kind);
                check(result.map(drop), operation);
            }
            states() - before
        }

        fn assert_draws(&mut self) {
            let states = self.draw(|result, operation| {
                result.unwrap_or_else(|error| panic!("{operation:?}: {error}"));
            });
            assert_eq!(states, 2);
        }

        /// Checks that both kinds are refused with `text` before any native
        /// call.
        fn assert_draws_refused(&mut self, text: &str) {
            let states = self.draw(|result, operation| assert_refused(result, operation, text));
            assert_eq!(states, 0);
        }
    }

    fn assert_refused(result: crate::Result<()>, operation: Operation, text: &str) {
        let error = result.expect_err(text);
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
        assert_eq!(error.operation(), operation, "{error}");
        assert!(error.to_string().contains(text), "{error}");
    }

    fn with_indirect_pass(f: impl FnOnce(&mut IndirectPass<'_, '_>)) {
        let log = Log::new();
        let raw = FakeRenderPass::create(&log, "pass");
        let view = FakeBuffer::create(&log, "view");
        let arguments = FakeBuffer::create(&log, "arguments");
        with_pass(raw, |pass| {
            pass.index_buffer = Some(pass_buffer(&log, "indices", 0));
            f(&mut IndirectPass {
                pass,
                log: &log,
                view,
                arguments,
            });
            Ok(())
        })
        .expect("the closure returns a value");
        // SAFETY: the test owns the reference of `create` of each fake and
        // releases each once. The pass releases its root object, which
        // releases the view, when the pass is freed.
        unsafe { FakeRenderPass::release_raw(raw) };
        // SAFETY: as above.
        unsafe { FakeBuffer::release_raw(view) };
        // SAFETY: as above.
        unsafe { FakeBuffer::release_raw(arguments) };
    }

    /// Checks that a bind of `textures` fails with `operation` and `text`, and
    /// that no indirect draw then runs with the pipeline of the bind before it.
    fn assert_bind_refused(
        textures: &[(RangeKind, BoundTexture)],
        operation: Operation,
        text: &str,
    ) {
        with_indirect_pass(|pass| {
            pass.bind(&[]).expect("no texture");
            pass.assert_draws();
            assert_refused(pass.bind(textures), operation, text);
            pass.assert_draws_refused("no pipeline is bound in the pass");
        });
    }

    const READ: RangeKind = RangeKind::ReadOnlyTexture(PLAIN_2D);
    const WRITE: RangeKind = RangeKind::MutableTexture(PLAIN_2D);

    fn read_texture() -> BoundTexture {
        bound_texture(TextureUsage::SHADER_RESOURCE)
    }

    fn written_texture() -> BoundTexture {
        bound_texture(TextureUsage::UNORDERED_ACCESS)
    }

    #[test]
    fn an_indirect_draw_is_refused_after_a_bind_of_a_texture_of_another_shape_or_kind() {
        let array = BoundTexture {
            dimension: TextureDimension::D2Array,
            ..read_texture()
        };
        let integers = BoundTexture {
            format: Format::R32Uint,
            ..read_texture()
        };
        for (texture, text) in [
            (array, "the texture has the shape D2Array"),
            (integers, "a shader reads the format R32Uint as"),
        ] {
            assert_bind_refused(&[(READ, texture)], Operation::SetTexture, text);
        }
    }

    #[test]
    fn an_indirect_draw_is_refused_after_a_bind_of_a_texture_that_no_shader_can_write() {
        let cube = BoundTexture {
            dimension: TextureDimension::Cube,
            ..written_texture()
        };
        let levels = BoundTexture {
            range: Subresources {
                mip_count: 2,
                ..WHOLE
            },
            ..written_texture()
        };
        let writes_cube = RangeKind::MutableTexture(TextureType {
            dimension: Some(TextureDimension::Cube),
            ..PLAIN_2D
        });
        for (kind, texture, text) in [
            (WRITE, read_texture(), "needs the use UNORDERED_ACCESS"),
            (writes_cube, cube, "no cube that a shader writes"),
            (WRITE, levels, "use a view of one"),
        ] {
            assert_bind_refused(&[(kind, texture)], Operation::SetTexture, text);
        }
    }

    #[test]
    fn an_indirect_draw_is_refused_after_a_bind_of_a_texture_of_another_declared_format() {
        let rgba16f = RangeKind::MutableTexture(TextureType {
            declared: Some(SlangImageFormat::SLANG_IMAGE_FORMAT_rgba16f),
            ..PLAIN_2D
        });
        assert_bind_refused(
            &[(rgba16f, written_texture())],
            Operation::SetTexture,
            "the parameter `image` has another format than the texture, whose format is Rgba8Unorm",
        );
    }

    #[test]
    fn an_indirect_draw_is_refused_after_a_bind_that_reads_and_writes_one_subresource() {
        assert_bind_refused(
            &[(READ, read_texture()), (WRITE, written_texture())],
            Operation::BindRenderPipeline,
            "take the mip level 0 of the layer 0 of one texture",
        );
    }

    #[test]
    fn an_indirect_draw_refuses_the_mip_level_and_layer_of_its_target_and_no_other() {
        let part = |mip, layer| BoundTexture {
            texture: texture(64),
            range: Subresources {
                mip,
                layer,
                ..WHOLE
            },
            ..read_texture()
        };
        with_indirect_pass(|pass| {
            for (mip, layer) in [(1, 0), (0, 1)] {
                pass.bind(&[(READ, part(mip, layer))])
                    .expect("another subresource");
                pass.assert_draws();
            }
            pass.bind(&[(READ, part(0, 0))]).expect("one access");
            pass.assert_draws_refused(
                "the mip level 0 of the layer 0 of a texture that a shader object of the pass binds is also a target of the pass",
            );
        });
    }

    #[test]
    fn an_indirect_draw_refuses_a_subresource_that_one_bind_reads_and_another_writes() {
        let part = |texture: BoundTexture, mip| BoundTexture {
            texture: self::texture(256),
            range: Subresources { mip, ..WHOLE },
            ..texture
        };
        with_indirect_pass(|pass| {
            pass.bind(&[(READ, part(read_texture(), 2))])
                .expect("one access");
            pass.assert_draws();
            pass.bind(&[(WRITE, part(written_texture(), 1))])
                .expect("one access");
            pass.assert_draws();
            pass.bind(&[(WRITE, part(written_texture(), 2))])
                .expect("one access");
            pass.assert_draws_refused("take the mip level 2 of the layer 0 of one texture");
        });
    }
}
