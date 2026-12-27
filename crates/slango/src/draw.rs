use std::borrow::Cow;
use std::fmt;
use std::marker::PhantomData;
use std::ops::Range;
use std::slice;

use crate::backend;
use crate::buffer::Buffer;
use crate::call::{
    self, Argument, Arguments, Attached, CallArgument, Heap, Parameters, Plan, Read, Subject,
    attach, attached, buffer_argument, insert, sampler_argument, texture_argument,
};
use crate::error::Result;
use crate::layout::{Scalar, slang_type};
use crate::marshal::{self, Element, PlainType, Value, VertexElement};
use crate::render::{PipelineBinding, PipelineSnapshot, RenderPipeline, StepMode};
use crate::resource_table::{ResourceHandle, ResourceTable};
use crate::sampler::Sampler;
use crate::texture::{Texture, TextureFormat, TextureShape};

mod record;

/// One draw with a [`RenderPipeline`], which collects the arguments of its
/// two entry points, its vertex buffers, and its targets, and then draws
/// triangles into the colour target on the GPU.
///
/// Get one from [`RenderPipeline::draw`]. Give each parameter of the vertex
/// and fragment entry points, which share the global parameters of the
/// module, by its parameter path, as for a [`Call`](crate::Call):
///
/// - [`Draw::set`] sets a plain value, a scalar, vector, matrix, or array
///   that the entry points declare as a global `uniform`, or as a field of a
///   `ConstantBuffer`, `cbuffer`, or `ParameterBlock`. A matrix is given as
///   its rows, so a transform written in Rust as rows works with
///   `mul(transform, position)` in Slang.
/// - [`Draw::bind`] binds a [`Buffer`] to a `StructuredBuffer` or
///   `RWStructuredBuffer`.
/// - [`Draw::texture`] binds a [`Texture`] to a parameter such as a
///   `Texture2D`.
/// - [`Draw::sampler`] binds a [`Sampler`] to a `SamplerState`.
/// - [`Draw::vertex`] gives the buffer of a vertex attribute, an input of
///   the vertex entry point such as `input.position`.
/// - [`Draw::target`] gives the colour target, the texture that the draw
///   draws into, which every draw needs, and [`Draw::clear`] clears it
///   first.
/// - [`Draw::depth`] gives the depth target, which a pipeline with a depth
///   format needs, and [`Draw::clear_depth`] clears it first.
/// - [`Draw::instances`] draws the triangles more than once.
///
/// Every setter always succeeds, and a later setter for the same parameter
/// path or vertex attribute replaces the earlier one. [`Draw::submit`] or
/// [`Draw::submit_indexed`] then checks every argument against the
/// pipeline before any work reaches the GPU, and draws. A draw keeps its
/// arguments, so it can draw again with the same arguments.
///
/// A draw borrows its pipeline, the buffers, the textures, and the samplers. A
/// setter takes the path as text that the draw borrows, such as a literal, or
/// as a `String`.
///
/// A draw is neither [`Send`] nor [`Sync`], because the pipeline that it
/// borrows stays on the thread that created its [`Device`](crate::Device).
/// The crate keeps all the GPU objects of a device on one thread whatever
/// graphics library runs them, so a program sends results to other threads
/// as plain data, such as the vector that [`Texture::read`] returns. This
/// program does not compile, because a draw is not `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::Draw<'static>>();
/// ```
///
/// This program does not compile either, because a draw is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::Draw<'static>>();
/// ```
///
/// # Examples
///
/// See the example of [`RenderPipeline::draw`].
pub struct Draw<'a> {
    pub(crate) pipeline: &'a RenderPipeline,
    pub(crate) arguments: Vec<(Cow<'a, str>, CallArgument<'a>)>,
    pub(crate) tables: Vec<&'a ResourceTable>,
    pub(crate) vertices: Vec<(Cow<'a, str>, BoundVertex<&'a backend::Buffer>)>,
    target: Option<BoundTarget<&'a backend::Texture>>,
    clear: Option<[f32; 4]>,
    depth: Option<BoundTarget<&'a backend::Texture>>,
    clear_depth: Option<f32>,
    instances: u32,
    thread_bound: PhantomData<*const ()>,
}

/// What the backend records and submits for one draw: the plan of the draw
/// and the arguments, vertex buffers, and targets that it binds.
pub(crate) struct Recording<'r, 'a> {
    pub(crate) label: &'r str,
    /// The bindings of the pipeline, in the order of the snapshot, which the
    /// entries of the plan index.
    pub(crate) bindings: &'r [PipelineBinding],
    pub(crate) plan: &'r DrawPlan,
    pub(crate) arguments: &'r [(Cow<'a, str>, CallArgument<'a>)],
    #[cfg_attr(
        not(feature = "rhi"),
        expect(
            dead_code,
            reason = "no table exists with the backend wgpu, so it attaches none"
        )
    )]
    pub(crate) tables: &'r [&'a ResourceTable],
    pub(crate) vertices: &'r [(Cow<'a, str>, BoundVertex<&'a backend::Buffer>)],
    pub(crate) target: Option<&'r BoundTarget<&'a backend::Texture>>,
    pub(crate) clear: Option<[f32; 4]>,
    pub(crate) depth: Option<&'r BoundTarget<&'a backend::Texture>>,
    pub(crate) clear_depth: Option<f32>,
    pub(crate) indices: Option<&'r backend::Buffer>,
}

/// The counts of a draw: of its vertices, or of its indices for an indexed
/// draw, and of its instances.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Counts {
    pub(crate) count: u32,
    pub(crate) instances: u32,
}

/// The buffer of a vertex attribute, with the facts that the checks of a
/// draw need.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BoundVertex<B> {
    pub(crate) handle: B,
    /// The Slang scalar type and the number of components of the elements
    /// of the buffer.
    pub(crate) element: (Scalar, u32),
    pub(crate) len: usize,
    pub(crate) on_device: bool,
    /// The identity of the buffer, which its clones share.
    pub(crate) identity: usize,
}

/// A colour or depth target of a draw, with the facts that the checks of a
/// draw need.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BoundTarget<V> {
    pub(crate) handle: V,
    pub(crate) shape: TextureShape,
    /// The mip levels of the texture that the handle covers.
    pub(crate) levels: Range<u32>,
    pub(crate) format: TextureFormat,
    pub(crate) size: [u32; 2],
    pub(crate) attachable: bool,
    pub(crate) on_device: bool,
    /// The identity of the texture, which its clones share.
    pub(crate) identity: usize,
}

/// The index buffer of an indexed draw, with the facts that the checks of a
/// draw need.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BoundIndex {
    pub(crate) len: usize,
    pub(crate) on_device: bool,
    /// The identity of the buffer, which its clones share.
    pub(crate) identity: usize,
}

/// How many vertices a draw draws: a number of vertices in the order of the
/// vertex buffers, or a number of indices from an index buffer.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Count {
    Vertices(u32),
    Indices { buffer: BoundIndex, count: u32 },
}

impl Count {
    fn number(self) -> u32 {
        match self {
            Self::Vertices(count) | Self::Indices { count, .. } => count,
        }
    }
}

/// The targets of a draw and the depth to which it clears the depth target,
/// with the facts that the checks of a draw need.
#[derive(Debug)]
pub(crate) struct Targets<'t, V> {
    pub(crate) colour: Option<&'t BoundTarget<V>>,
    pub(crate) depth: Option<&'t BoundTarget<V>>,
    pub(crate) clear_depth: Option<f32>,
}

/// What a draw binds: the [`Plan`] of its parameters, and the vertex buffer
/// of each slot, as the index of its argument among the vertex buffers.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct DrawPlan {
    pub(crate) plan: Plan,
    pub(crate) vertex_buffers: Vec<(u32, usize)>,
}

impl RenderPipeline {
    /// Starts a draw with the pipeline, to which the returned [`Draw`] adds
    /// the arguments and the targets before it draws.
    ///
    /// # Examples
    ///
    /// This example draws a quad of two triangles through an index buffer
    /// into a target of 64 by 64 pixels. The quad covers the whole target and
    /// shows a texture of two by two pixels, red and blue, through a
    /// sampler, after the identity transform. The top-left pixel of the
    /// target shows the top-left pixel of the texture. It needs a GPU driver
    /// or a software driver at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{
    ///     Buffer, ColourFormat, Device, DeviceOptions, RenderPipeline, RenderPipelineOptions,
    ///     Sampler, SamplerOptions, Texture, TextureFormat,
    /// };
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module_from_source(
    ///     "quad",
    ///     r#"
    ///         struct VIn { float2 position : POSITION; float2 uv : TEXCOORD0; };
    ///         struct VOut { float4 position : SV_Position; float2 uv : TEXCOORD0; };
    ///
    ///         uniform float4x4 transform;
    ///         Texture2D<float4> image;
    ///         SamplerState imageSampler;
    ///
    ///         [shader("vertex")]
    ///         VOut vsMain(VIn input)
    ///         {
    ///             VOut output;
    ///             output.position = mul(transform, float4(input.position, 0.0, 1.0));
    ///             output.uv = input.uv;
    ///             return output;
    ///         }
    ///
    ///         [shader("fragment")]
    ///         float4 fsMain(VOut input) : SV_Target
    ///         {
    ///             return image.Sample(imageSampler, input.uv);
    ///         }
    ///     "#,
    /// )?;
    /// let options = RenderPipelineOptions::default();
    /// let pipeline = RenderPipeline::new(&module, "vsMain", "fsMain", &options)?;
    /// let corners = [[-1.0_f32, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
    /// let positions = Buffer::from_slice(&device, &corners)?;
    /// let uvs = Buffer::from_slice(&device, &[[0.0_f32, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]])?;
    /// let indices = Buffer::from_slice(&device, &[0_u32, 1, 2, 0, 2, 3])?;
    /// let red_and_blue = [[255, 0, 0, 255], [0, 0, 255, 255], [0, 0, 255, 255], [255, 0, 0, 255]];
    /// let image = Texture::from_pixels(&device, [2, 2], ColourFormat::Rgba8Unorm, &red_and_blue)?;
    /// let sampler = Sampler::new(&device, &SamplerOptions::default())?;
    /// let target = Texture::zeroed(&device, [64, 64], TextureFormat::Rgba8Unorm)?;
    /// let identity = [
    ///     [1.0_f32, 0.0, 0.0, 0.0],
    ///     [0.0, 1.0, 0.0, 0.0],
    ///     [0.0, 0.0, 1.0, 0.0],
    ///     [0.0, 0.0, 0.0, 1.0],
    /// ];
    /// pipeline
    ///     .draw()
    ///     .set("transform", identity)
    ///     .texture("image", &image)
    ///     .sampler("imageSampler", &sampler)
    ///     .vertex("input.position", &positions)
    ///     .vertex("input.uv", &uvs)
    ///     .target(&target)
    ///     .clear([0.0, 0.0, 0.0, 1.0])
    ///     .submit_indexed(&indices, 6)?;
    /// let pixels: Vec<[u8; 4]> = target.read()?;
    /// assert_eq!(pixels[0], [255, 0, 0, 255]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn draw(&self) -> Draw<'_> {
        Draw {
            pipeline: self,
            arguments: Vec::new(),
            tables: Vec::new(),
            vertices: Vec::new(),
            target: None,
            clear: None,
            depth: None,
            clear_depth: None,
            instances: 1,
            thread_bound: PhantomData,
        }
    }
}

impl<'a> Draw<'a> {
    /// Sets the plain value at a parameter path to `value`.
    ///
    /// [`Value`] lists the Rust types that stand for the plain values of
    /// Slang. The draw checks that the value matches the Slang type of the
    /// parameter, and writes it where the entry points read it.
    ///
    /// # Examples
    ///
    /// See the example of [`RenderPipeline::draw`].
    pub fn set<V: Value>(&mut self, path: impl Into<Cow<'a, str>>, value: V) -> &mut Self {
        insert(
            &mut self.arguments,
            path.into(),
            Argument::Value(marshal::marshal(&value)),
        );
        self
    }

    /// Binds a buffer to the buffer parameter at a parameter path.
    ///
    /// The draw checks that the buffer belongs to the device of the
    /// pipeline, is not empty, and has elements of the size of the elements
    /// of the parameter. When the elements of the parameter are scalars or
    /// vectors, it also checks that the elements of the buffer have their
    /// scalar type and number of components, as [`Call::bind`](crate::Call::bind)
    /// states.
    ///
    /// # Examples
    ///
    /// See the example of [`Kernel::call`](crate::Kernel::call), whose
    /// [`Call::bind`](crate::Call::bind) works the same way.
    pub fn bind<T: Element>(
        &mut self,
        path: impl Into<Cow<'a, str>>,
        buffer: &'a Buffer<T>,
    ) -> &mut Self {
        let argument = buffer_argument(buffer, &self.pipeline.device);
        insert(&mut self.arguments, path.into(), argument);
        self
    }

    /// Binds a texture to the texture parameter at a parameter path, such as a
    /// `Texture2D`.
    ///
    /// The draw checks the rules of [`Call::texture`](crate::Call::texture).
    ///
    /// # Examples
    ///
    /// See the example of [`RenderPipeline::draw`].
    pub fn texture(&mut self, path: impl Into<Cow<'a, str>>, texture: &'a Texture) -> &mut Self {
        let argument = texture_argument(texture, &self.pipeline.device);
        insert(&mut self.arguments, path.into(), argument);
        self
    }

    /// Binds a sampler to the `SamplerState` or `SamplerComparisonState`
    /// parameter at a parameter path.
    ///
    /// The draw checks the rules of [`Call::sampler`](crate::Call::sampler).
    ///
    /// # Examples
    ///
    /// See the example of [`RenderPipeline::draw`].
    pub fn sampler(&mut self, path: impl Into<Cow<'a, str>>, sampler: &'a Sampler) -> &mut Self {
        let argument = sampler_argument(sampler, &self.pipeline.device);
        insert(&mut self.arguments, path.into(), argument);
        self
    }

    /// Attaches a resource table, whose entries the shaders reach through
    /// handles, as [`Call::resources`](crate::Call::resources) describes.
    ///
    /// The mip level of a target cannot be a part of an entry of the table, and
    /// a vertex or index buffer cannot be an entry for reading and writing. A draw
    /// whose shaders reach resources through handles cannot take a table with
    /// an acceleration structure.
    ///
    /// # Examples
    ///
    /// See the example of [`ResourceTable`], whose
    /// [`Call::resources`](crate::Call::resources) works the same way.
    pub fn resources(&mut self, table: &'a ResourceTable) -> &mut Self {
        attach(&mut self.tables, table);
        self
    }

    /// Gives a handle of a [`ResourceTable`] to the `DescriptorHandle`
    /// parameter at a parameter path, as [`Call::handle`](crate::Call::handle)
    /// describes.
    ///
    /// # Examples
    ///
    /// See the example of [`ResourceTable::add_texture`], whose
    /// [`Call::handle`](crate::Call::handle) works the same way.
    pub fn handle(
        &mut self,
        path: impl Into<Cow<'a, str>>,
        handle: impl Into<ResourceHandle>,
    ) -> &mut Self {
        insert(
            &mut self.arguments,
            path.into(),
            Argument::Handle(handle.into()),
        );
        self
    }

    /// Gives the buffer of the vertex attribute at a parameter path, such as
    /// `input.position` for the field `position` of the parameter `input` of
    /// the vertex entry point.
    ///
    /// Element `i` of the buffer is the value of the attribute for vertex
    /// `i`, or for instance `i` when the attribute steps once per instance,
    /// as [`RenderPipelineOptions::instance_attributes`](crate::RenderPipelineOptions::instance_attributes)
    /// states. The draw checks that the buffer belongs to the device of the
    /// pipeline, is not empty, and has elements of the Slang type of the
    /// attribute, such as `[f32; 2]` for a `float2` or `u32` for a `uint`.
    ///
    /// # Examples
    ///
    /// See the example of [`RenderPipeline::draw`].
    pub fn vertex<T: VertexElement>(
        &mut self,
        path: impl Into<Cow<'a, str>>,
        buffer: &'a Buffer<T>,
    ) -> &mut Self {
        let bound = BoundVertex {
            handle: buffer.backend(),
            element: element_type::<T>(),
            len: buffer.len(),
            on_device: buffer.is_on(&self.pipeline.device),
            identity: buffer.identity(),
        };
        insert(&mut self.vertices, path.into(), bound);
        self
    }

    /// Gives the colour target, the texture that the draw draws into.
    ///
    /// The draw checks that the texture belongs to the device of the
    /// pipeline, is one mip level of a two-dimensional texture, has the colour
    /// format of the pipeline, and can be drawn into. [`Texture::level`] gives
    /// one level of a texture that has several. A texture from `wgpu_30::texture_from_view`, such as the texture
    /// of a frame of a window, is a target like any other.
    ///
    /// # Examples
    ///
    /// See the example of [`RenderPipeline::draw`].
    pub fn target(&mut self, texture: &'a Texture) -> &mut Self {
        self.target = Some(bound_target(texture, self.pipeline));
        self
    }

    /// Clears the colour target to a colour, given as red, green, blue, and
    /// alpha from 0.0 to 1.0, before the draw draws into it.
    ///
    /// Without it, the draw keeps the pixels that the colour target already
    /// holds and draws over them.
    ///
    /// # Examples
    ///
    /// See the example of [`RenderPipeline::draw`].
    pub fn clear(&mut self, colour: [f32; 4]) -> &mut Self {
        self.clear = Some(colour);
        self
    }

    /// Gives the depth target, a texture of the format
    /// [`TextureFormat::Depth32Float`] that holds the depth of the nearest
    /// triangle at each pixel.
    ///
    /// A pipeline whose
    /// [`RenderPipelineOptions::depth_format`](crate::RenderPipelineOptions::depth_format)
    /// is set needs a depth target, and every other pipeline rejects one. The
    /// draw checks that the texture belongs to the device of the pipeline,
    /// has the depth format of the pipeline, and has the size of the colour
    /// target.
    ///
    /// # Examples
    ///
    /// This example draws a triangle with a depth test into a colour target
    /// and a depth target of 4 by 4 pixels, and clears the depth to 1.0, the
    /// farthest depth, first. It needs a GPU driver or a software driver at
    /// run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{
    ///     Buffer, DepthFormat, Device, DeviceOptions, RenderPipeline, RenderPipelineOptions,
    ///     Texture, TextureFormat,
    /// };
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module_from_source(
    ///     "depth",
    ///     r#"
    ///         [shader("vertex")]
    ///         float4 vsMain(float3 position : POSITION) : SV_Position
    ///         {
    ///             return float4(position, 1.0);
    ///         }
    ///
    ///         [shader("fragment")]
    ///         float4 fsMain() : SV_Target { return float4(1.0, 1.0, 1.0, 1.0); }
    ///     "#,
    /// )?;
    /// let options = RenderPipelineOptions::default().with_depth_format(DepthFormat::Depth32Float);
    /// let pipeline = RenderPipeline::new(&module, "vsMain", "fsMain", &options)?;
    /// let triangle = [[-1.0_f32, -1.0, 0.5], [3.0, -1.0, 0.5], [-1.0, 3.0, 0.5]];
    /// let positions = Buffer::from_slice(&device, &triangle)?;
    /// let target = Texture::zeroed(&device, [4, 4], TextureFormat::Rgba8Unorm)?;
    /// let depth = Texture::zeroed(&device, [4, 4], TextureFormat::Depth32Float)?;
    /// pipeline
    ///     .draw()
    ///     .vertex("position", &positions)
    ///     .target(&target)
    ///     .clear([0.0, 0.0, 0.0, 1.0])
    ///     .depth(&depth)
    ///     .clear_depth(1.0)
    ///     .submit(3)?;
    /// assert_eq!(target.read()?, [[255; 4]; 16]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn depth(&mut self, texture: &'a Texture) -> &mut Self {
        self.depth = Some(bound_target(texture, self.pipeline));
        self
    }

    /// Clears the depth target to a depth from 0.0, the nearest, to 1.0, the
    /// farthest, before the draw tests and writes it.
    ///
    /// Without it, the draw keeps the depths that the depth target already
    /// holds. The draw checks that the depth is from 0.0 to 1.0, and so not
    /// NaN, also when the draw has no depth target, which then ignores it.
    ///
    /// # Examples
    ///
    /// See the example of [`Draw::depth`].
    pub fn clear_depth(&mut self, depth: f32) -> &mut Self {
        self.clear_depth = Some(depth);
        self
    }

    /// Sets the number of instances that the draw draws, copies of its
    /// triangles for which the attributes in
    /// [`RenderPipelineOptions::instance_attributes`](crate::RenderPipelineOptions::instance_attributes)
    /// step, which is 1 by default.
    ///
    /// A count of zero draws nothing and still clears the targets.
    ///
    /// # Examples
    ///
    /// This example draws one triangle at each of two places, whose offsets
    /// are in a buffer that steps once per instance. It is compiled but not
    /// run:
    ///
    /// ```no_run
    /// use slango::{Buffer, Device, RenderPipeline, RenderPipelineOptions, Texture};
    ///
    /// fn draw(device: &Device, target: &Texture) -> slango::Result<()> {
    ///     let module = device.load_module_from_source(
    ///         "instances",
    ///         r#"
    ///             [shader("vertex")]
    ///             float4 vsMain(float2 position : POSITION, float2 offset : OFFSET) : SV_Position
    ///             {
    ///                 return float4(position + offset, 0.0, 1.0);
    ///             }
    ///
    ///             [shader("fragment")]
    ///             float4 fsMain() : SV_Target { return float4(1.0, 1.0, 1.0, 1.0); }
    ///         "#,
    ///     )?;
    ///     let options = RenderPipelineOptions::default().with_instance_attributes(["offset"]);
    ///     let pipeline = RenderPipeline::new(&module, "vsMain", "fsMain", &options)?;
    ///     let positions = Buffer::from_slice(device, &[[0.0_f32, 0.0], [0.5, 0.0], [0.0, 0.5]])?;
    ///     let offsets = Buffer::from_slice(device, &[[-0.75_f32, 0.0], [0.25, 0.0]])?;
    ///     pipeline
    ///         .draw()
    ///         .vertex("position", &positions)
    ///         .vertex("offset", &offsets)
    ///         .target(target)
    ///         .instances(2)
    ///         .submit(3)
    /// }
    /// # let _ = draw;
    /// ```
    pub fn instances(&mut self, count: u32) -> &mut Self {
        self.instances = count;
        self
    }

    /// Draws the first `vertices` vertices of the vertex buffers, three
    /// vertices for each triangle, as many times as [`Draw::instances`] says.
    ///
    /// The draw records one render pass with this one draw, which first
    /// clears the targets that [`Draw::clear`] and [`Draw::clear_depth`]
    /// clear, submits it to the GPU, and returns without waiting for it.
    /// [`Texture::read`] waits for it and returns the pixels. A count of zero
    /// draws nothing and still clears, after the arguments have been
    /// checked.
    ///
    /// # Examples
    ///
    /// See the example of [`Draw::depth`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) of these kinds, before any work
    /// reaches the GPU unless the kind is
    /// [`ErrorKind::Backend`](crate::ErrorKind::Backend):
    ///
    /// - [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument)
    ///   for each mistake that [`Call::dispatch`](crate::Call::dispatch)
    ///   reports for a parameter. A colour target that is not one mip level of
    ///   a two-dimensional texture gives it as well. It is also returned when a path names no
    ///   vertex attribute, a vertex attribute that the vertex entry point
    ///   uses has no buffer, a vertex buffer belongs to another device, is
    ///   empty, has elements of another Slang type than its attribute, or is
    ///   also bound to a read-write parameter that the draw uses, the colour
    ///   target is missing, or a target belongs to another
    ///   device, has another format than the pipeline, or cannot be drawn
    ///   into. A depth target given to a pipeline without a depth format, or
    ///   missing for one with it, or of another size than the colour target,
    ///   is rejected too. So are a depth given to [`Draw::clear_depth`]
    ///   outside 0.0 to 1.0, vertex buffers of the attributes that step per
    ///   vertex, or of those that step per instance, with different lengths,
    ///   and a count of vertices or instances larger than the length of those
    ///   buffers. A target that is an entry of a [`ResourceTable`] of the draw
    ///   is rejected too, and so is a table with an acceleration structure
    ///   when the shaders reach resources through handles.
    /// - [`ErrorKind::UnsupportedParameter`](crate::ErrorKind::UnsupportedParameter)
    ///   when the reflected layout of a plain value does not hold the value.
    /// - [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), with the
    ///   feature `wgpu` only, for a texture that
    ///   [`Call::dispatch`](crate::Call::dispatch) reports with this kind.
    /// - [`ErrorKind::Backend`](crate::ErrorKind::Backend) when wgpu, or
    ///   slang-rhi with the feature `rhi`, reports an error while it prepares
    ///   or submits the work, such as when the draw samples or writes a
    ///   texture that is also its target.
    ///
    /// # Platform support
    ///
    /// With the feature `rhi` on Vulkan, slang-rhi does not synchronize two
    /// draws into the same depth target, one right after the other. When the
    /// second keeps the depths, it may load old ones on some GPUs. This was
    /// not observed.
    pub fn submit(&self, vertices: u32) -> Result<()> {
        self.run(Count::Vertices(vertices), None)
    }

    /// Draws the vertices that the first `count` indices of `indices` select,
    /// three indices for each triangle, so that triangles can share vertices.
    ///
    /// It works as [`Draw::submit`] does. The draw does not read the
    /// indices, so an index past the end of the vertex buffers reaches the
    /// GPU, whose handling of it rests on wgpu, or slang-rhi with the feature
    /// `rhi`, and on the driver.
    ///
    /// # Examples
    ///
    /// See the example of [`RenderPipeline::draw`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) of the kinds that [`Draw::submit`]
    /// returns, and of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument)
    /// when the index buffer belongs to another device, is empty, holds
    /// fewer than `count` indices, or is also bound to a read-write
    /// parameter that the draw uses.
    pub fn submit_indexed(&self, indices: &Buffer<u32>, count: u32) -> Result<()> {
        let buffer = self.bound_index(indices);
        self.run(Count::Indices { buffer, count }, Some(indices.backend()))
    }

    /// Returns the facts of the index buffer `indices` that the checks read.
    pub(crate) fn bound_index(&self, indices: &Buffer<u32>) -> BoundIndex {
        BoundIndex {
            len: indices.len(),
            on_device: indices.is_on(&self.pipeline.device),
            identity: indices.identity(),
        }
    }

    fn run(&self, count: Count, indices: Option<&backend::Buffer>) -> Result<()> {
        submit(self.pipeline, slice::from_ref(self), count, indices)
    }

    /// Checks the draw of `count` and returns what it binds.
    fn plan(&self, count: Count) -> Result<DrawPlan> {
        plan_draw(
            &self.pipeline.snapshot,
            &self.arguments,
            &attached(&self.tables, &self.pipeline.device),
            &self.vertices,
            &self.targets(),
            count,
            self.instances,
        )
    }

    pub(crate) fn subject(&self) -> Subject<'_> {
        subject(&self.pipeline.snapshot)
    }

    pub(crate) fn targets(&self) -> Targets<'_, &backend::Texture> {
        Targets {
            colour: self.target.as_ref(),
            depth: self.depth.as_ref(),
            clear_depth: self.clear_depth,
        }
    }

    fn counts(&self, count: Count) -> Counts {
        Counts {
            count: count.number(),
            instances: self.instances,
        }
    }

    /// Returns what the backend records for the draw that `plan` planned,
    /// apart from its counts, with the index buffer `indices` for an indexed
    /// draw.
    pub(crate) fn recording<'r>(
        &'r self,
        plan: &'r DrawPlan,
        indices: Option<&'r backend::Buffer>,
    ) -> Recording<'r, 'a> {
        let snapshot = &self.pipeline.snapshot;
        Recording {
            label: &snapshot.vertex,
            bindings: &snapshot.bindings,
            plan,
            arguments: &self.arguments,
            tables: &self.tables,
            vertices: &self.vertices,
            target: self.target.as_ref(),
            clear: self.clear,
            depth: self.depth.as_ref(),
            clear_depth: self.clear_depth,
            indices,
        }
    }
}

/// Draws `vertices` vertices with each of `draws`, which are draws of
/// `pipeline`, in their order and in one submission.
pub(crate) fn submit_all(
    pipeline: &RenderPipeline,
    draws: &[Draw<'_>],
    vertices: u32,
) -> Result<()> {
    submit(pipeline, draws, Count::Vertices(vertices), None)
}

fn submit(
    pipeline: &RenderPipeline,
    draws: &[Draw<'_>],
    count: Count,
    indices: Option<&backend::Buffer>,
) -> Result<()> {
    let plans = draws
        .iter()
        .map(|draw| draw.plan(count))
        .collect::<Result<Vec<DrawPlan>>>()?;
    let recordings: Vec<(Recording<'_, '_>, Counts)> = draws
        .iter()
        .zip(&plans)
        .map(|(draw, plan)| (draw.recording(plan, indices), draw.counts(count)))
        .collect();
    pipeline.inner.draw(
        pipeline.device.backend(),
        subject(&pipeline.snapshot),
        &recordings,
    )
}

impl fmt::Debug for Draw<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let paths: Vec<&str> = self.arguments.iter().map(|(path, _)| &**path).collect();
        let vertices: Vec<&str> = self.vertices.iter().map(|(path, _)| &**path).collect();
        f.debug_struct("Draw")
            .field("vertex", &self.pipeline.snapshot.vertex)
            .field("fragment", &self.pipeline.snapshot.fragment)
            .field("arguments", &paths)
            .field("vertices", &vertices)
            .finish_non_exhaustive()
    }
}

fn bound_target<'a>(
    texture: &'a Texture,
    pipeline: &RenderPipeline,
) -> BoundTarget<&'a backend::Texture> {
    BoundTarget {
        handle: texture.backend(),
        shape: texture.shape(),
        levels: texture.facts().mip_levels(),
        format: texture.format(),
        size: texture.size(),
        attachable: texture.is_attachable(),
        on_device: texture.is_on(&pipeline.device),
        identity: texture.identity(),
    }
}

fn subject(snapshot: &PipelineSnapshot) -> Subject<'_> {
    Subject::Pipeline {
        vertex: &snapshot.vertex,
        fragment: &snapshot.fragment,
    }
}

/// Returns the Slang scalar type and the number of components of the
/// elements of a `Buffer<T>`, such as `float` and 2 for `[f32; 2]`, which
/// are those of the vertex attribute that the buffer can hold.
pub(crate) fn element_type<T: VertexElement>() -> (Scalar, u32) {
    let PlainType { scalar, dims } = T::value_type();
    let components = dims
        .first()
        .and_then(|&length| u32::try_from(length).ok())
        .unwrap_or(1);
    (scalar, components)
}

/// Checks a draw against the snapshot of its pipeline, before any call of
/// the backend, and returns what the draw binds.
///
/// It fails with [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument)
/// on the first failure of these checks, in this order:
///
/// 1. Each argument of a parameter, in the order given, as a call checks
///    it, and then each vertex buffer, in the order given: its path names a
///    vertex attribute, and the buffer belongs to the device, is not empty,
///    and has the attribute's scalar type and component count.
/// 2. Each used parameter that no argument gives, as a call checks it, then
///    a buffer bound to a used read-write parameter that is also bound to a
///    used read-only parameter, the vertex buffer of a used attribute, or the
///    index buffer, and then each used vertex attribute without a buffer, in
///    the order of locations.
/// 3. The colour target is given, belongs to the device, is one mip level of a
///    two-dimensional texture, has the pipeline's colour format, and can be drawn into. A depth target is given exactly
///    when the pipeline has a depth format, belongs to the device, has that
///    format, can be drawn into, and has the size of the colour target. The
///    depth to which the draw clears the depth target, when it is given, is
///    from 0.0 to 1.0, also when the draw has no depth target. No target is
///    an entry of a table of the draw.
/// 4. The used vertex buffers that step per vertex have one length, and so
///    do those that step per instance. The index buffer of an indexed draw
///    belongs to the device and is not empty. The count of vertices, or of
///    indices, is at most the length of those buffers or of the index
///    buffer, and the count of instances is at most the length of the
///    buffers that step per instance, when there are any.
///
/// A vertex buffer for an attribute that the vertex entry point does not use
/// is checked and then ignored, as an argument for an unused parameter is.
pub(crate) fn plan_draw<N: AsRef<str>, B, V, S, A, M>(
    snapshot: &PipelineSnapshot,
    arguments: &Arguments<N, B, V, S, A, M>,
    tables: &[Attached<'_>],
    vertices: &[(N, BoundVertex<B>)],
    targets: &Targets<'_, V>,
    count: Count,
    instances: u32,
) -> Result<DrawPlan> {
    let index = match count {
        Count::Vertices(_) => None,
        Count::Indices { buffer, .. } => Some(buffer),
    };
    let (plan, lengths) = plan_sources(snapshot, arguments, tables, vertices, targets, index)?;
    check_counts(subject(snapshot), &lengths, count, instances)?;
    Ok(plan)
}

/// Makes every check of [`plan_draw`] except those of the counts, for a draw
/// with the index buffer `index` when it is indexed, and returns what the draw
/// binds with the lengths of its vertex buffers.
pub(crate) fn plan_sources<N: AsRef<str>, B, V, S, A, M>(
    snapshot: &PipelineSnapshot,
    arguments: &Arguments<N, B, V, S, A, M>,
    tables: &[Attached<'_>],
    vertices: &[(N, BoundVertex<B>)],
    targets: &Targets<'_, V>,
    index: Option<BoundIndex>,
) -> Result<(DrawPlan, Lengths)> {
    let subject = subject(snapshot);
    let heap = Heap {
        uses: snapshot.uses_heap,
        tables,
    };
    let parameters = Parameters {
        subject,
        bindings: &snapshot.bindings,
        immediates: None,
        heap,
    };
    let checked = call::check_arguments(parameters, arguments)?;
    check_vertices(snapshot, subject, vertices)?;
    let reads = reads(snapshot, vertices, index);
    let plan = call::finish(parameters, arguments, checked, &reads)?;
    let vertex_buffers = require_vertices(snapshot, subject, vertices)?;
    check_targets(snapshot, subject, targets.colour, targets.depth)?;
    check_target_entries(subject, heap, targets)?;
    check_clear_depth(subject, targets.clear_depth)?;
    let lengths = lengths(snapshot, subject, vertices)?;
    if let Some(index) = index {
        check_index(subject, index)?;
    }
    Ok((
        DrawPlan {
            plan,
            vertex_buffers,
        },
        lengths,
    ))
}

/// Returns the buffers that a draw reads outside its parameters, each with
/// its identity: the vertex buffer of each used attribute, in the order
/// given, and the index buffer of an indexed draw.
pub(crate) fn reads<'v, N: AsRef<str>, B>(
    snapshot: &PipelineSnapshot,
    vertices: &'v [(N, BoundVertex<B>)],
    index: Option<BoundIndex>,
) -> Vec<(Read<'v>, usize)> {
    let used = |path: &str| {
        snapshot
            .inputs
            .iter()
            .any(|input| input.slot.is_some() && input.attribute.path == path)
    };
    let mut reads: Vec<(Read<'v>, usize)> = vertices
        .iter()
        .map(|(path, bound)| (path.as_ref(), bound))
        .filter(|(path, _)| used(path))
        .map(|(path, bound)| (Read::Vertex(path), bound.identity))
        .collect();
    if let Some(index) = index {
        reads.push((Read::Index, index.identity));
    }
    reads
}

fn check_vertices<N: AsRef<str>, B>(
    snapshot: &PipelineSnapshot,
    subject: Subject<'_>,
    vertices: &[(N, BoundVertex<B>)],
) -> Result<()> {
    for (path, bound) in vertices {
        let path = path.as_ref();
        let Some(input) = snapshot
            .inputs
            .iter()
            .find(|input| input.attribute.path == path)
        else {
            return Err(subject.invalid(format!(
                "{subject} has no vertex attribute at the path `{path}`"
            )));
        };
        if !bound.on_device {
            return Err(subject.invalid(format!(
                "the vertex buffer of the attribute `{path}` of {subject} belongs to another device"
            )));
        }
        if bound.len == 0 {
            return Err(subject.invalid(format!(
                "the vertex buffer of the attribute `{path}` of {subject} is empty"
            )));
        }
        let attribute = &input.attribute;
        let (scalar, components) = bound.element;
        if (scalar, components) != (attribute.scalar, attribute.components) {
            return Err(subject.invalid(format!(
                "the vertex attribute `{path}` of {subject} has the type {}, and its vertex buffer has elements of the type {}",
                slang_type(attribute.scalar, attribute.components),
                slang_type(scalar, components)
            )));
        }
    }
    Ok(())
}

/// Fails on the first used vertex attribute, in the order of locations, that
/// has no vertex buffer, and otherwise returns the slot of each used
/// attribute with the index of its buffer among `vertices`.
fn require_vertices<N: AsRef<str>, B>(
    snapshot: &PipelineSnapshot,
    subject: Subject<'_>,
    vertices: &[(N, BoundVertex<B>)],
) -> Result<Vec<(u32, usize)>> {
    snapshot
        .inputs
        .iter()
        .filter_map(|input| input.slot.map(|slot| (slot, &input.attribute.path)))
        .map(|(slot, path)| {
            vertices
                .iter()
                .position(|(given, _)| given.as_ref() == path)
                .map(|index| (slot, index))
                .ok_or_else(|| {
                    subject.invalid(format!(
                        "no vertex buffer is given for the vertex attribute `{path}` of {subject}"
                    ))
                })
        })
        .collect()
}

fn check_targets<V>(
    snapshot: &PipelineSnapshot,
    subject: Subject<'_>,
    target: Option<&BoundTarget<V>>,
    depth: Option<&BoundTarget<V>>,
) -> Result<()> {
    let Some(target) = target else {
        return Err(subject.invalid(format!("the draw with {subject} has no colour target")));
    };
    check_target(
        subject,
        "colour",
        target,
        snapshot.options.colour_format.into(),
    )?;
    match (snapshot.options.depth_format, depth) {
        (None, None) => Ok(()),
        (Some(_), None) => Err(subject.invalid(format!(
            "{subject} has a depth format, and the draw has no depth target"
        ))),
        (None, Some(_)) => Err(subject.invalid(format!(
            "{subject} has no depth format, and the draw has a depth target"
        ))),
        (Some(format), Some(depth)) => {
            check_target(subject, "depth", depth, format.into())?;
            if depth.size == target.size {
                return Ok(());
            }
            let [width, height] = depth.size;
            let [target_width, target_height] = target.size;
            Err(subject.invalid(format!(
                "the depth target of the draw with {subject} has {width} by {height} pixels, and the colour target has {target_width} by {target_height}"
            )))
        }
    }
}

/// Fails with [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument)
/// when a target is also an entry of an attached table, whose shaders may
/// sample it.
fn check_target_entries<V>(
    subject: Subject<'_>,
    heap: Heap<'_>,
    targets: &Targets<'_, V>,
) -> Result<()> {
    for (what, target) in [("colour", targets.colour), ("depth", targets.depth)] {
        let written = target.and_then(|target| heap.texture_level(target.identity, &target.levels));
        if let Some(level) = written {
            return Err(subject.invalid(format!(
                "the {what} target of the draw with {subject}, of which the draw writes the mip level {level}, is an entry of a resource table of the draw, so draw into another texture or attach a table without it"
            )));
        }
    }
    Ok(())
}

fn check_clear_depth(subject: Subject<'_>, clear_depth: Option<f32>) -> Result<()> {
    match clear_depth {
        Some(depth) if !(0.0..=1.0).contains(&depth) => Err(subject.invalid(format!(
            "the draw with {subject} clears the depth target to {depth:?}, and a depth is from 0.0 to 1.0"
        ))),
        _ => Ok(()),
    }
}

fn check_target<V>(
    subject: Subject<'_>,
    what: &str,
    target: &BoundTarget<V>,
    format: TextureFormat,
) -> Result<()> {
    if !target.on_device {
        return Err(subject.invalid(format!(
            "the {what} target of the draw with {subject} belongs to another device"
        )));
    }
    if target.shape != TextureShape::D2 {
        return Err(subject.invalid(format!(
            "the {what} target of the draw with {subject} is a `{}`, and a draw draws into a `Texture2D`",
            target.shape.slang_name()
        )));
    }
    if target.levels.len() != 1 {
        return Err(subject.invalid(format!(
            "the {what} target of the draw with {subject} has {} mip levels, and a draw draws into one, so give the handle that `Texture::level` returns",
            target.levels.len()
        )));
    }
    if target.format != format {
        return Err(subject.invalid(format!(
            "the {what} target of the draw with {subject} has the format {:?}, and the pipeline draws into the format {format:?}",
            target.format
        )));
    }
    if !target.attachable {
        return Err(subject.invalid(format!(
            "the {what} target of the draw with {subject} lacks the usage {}, which a draw needs to draw into it",
            backend::TARGET_USAGE
        )));
    }
    Ok(())
}

/// The lengths of the used vertex buffers of a draw that step once per vertex,
/// and of those that step once per instance, when there are any.
pub(crate) struct Lengths {
    per_vertex: Option<usize>,
    per_instance: Option<usize>,
}

/// Fails when the used vertex buffers of one step mode have different lengths,
/// and otherwise returns the length of each step mode.
fn lengths<N: AsRef<str>, B>(
    snapshot: &PipelineSnapshot,
    subject: Subject<'_>,
    vertices: &[(N, BoundVertex<B>)],
) -> Result<Lengths> {
    let length = |step_mode: StepMode, steps: &str| -> Result<Option<usize>> {
        let mut first: Option<(&str, usize)> = None;
        for input in &snapshot.inputs {
            if input.slot.is_none() || input.step_mode != step_mode {
                continue;
            }
            let path = input.attribute.path.as_str();
            let Some((_, bound)) = vertices.iter().find(|(given, _)| given.as_ref() == path) else {
                continue;
            };
            match first {
                None => first = Some((path, bound.len)),
                Some((first_path, len)) if len != bound.len => {
                    return Err(subject.invalid(format!(
                        "the vertex buffers of the attributes `{first_path}` and `{path}` of {subject}, which step once per {steps}, have the different lengths {len} and {}",
                        bound.len
                    )));
                }
                Some(_) => {}
            }
        }
        Ok(first.map(|(_, len)| len))
    };
    Ok(Lengths {
        per_vertex: length(StepMode::Vertex, "vertex")?,
        per_instance: length(StepMode::Instance, "instance")?,
    })
}

fn check_index(subject: Subject<'_>, index: BoundIndex) -> Result<()> {
    if !index.on_device {
        return Err(subject.invalid(format!(
            "the index buffer of the draw with {subject} belongs to another device"
        )));
    }
    if index.len == 0 {
        return Err(subject.invalid(format!(
            "the index buffer of the draw with {subject} is empty"
        )));
    }
    Ok(())
}

fn check_counts(
    subject: Subject<'_>,
    lengths: &Lengths,
    count: Count,
    instances: u32,
) -> Result<()> {
    let within = |count: u32, len: usize| usize::try_from(count).is_ok_and(|count| count <= len);
    match count {
        Count::Vertices(count) => {
            if let Some(len) = lengths.per_vertex
                && !within(count, len)
            {
                return Err(subject.invalid(format!(
                    "the draw with {subject} draws {count} vertices, and the vertex buffers that step once per vertex hold {len}"
                )));
            }
        }
        Count::Indices { buffer, count } => {
            if !within(count, buffer.len) {
                return Err(subject.invalid(format!(
                    "the draw with {subject} draws {count} indices, and the index buffer holds {}",
                    buffer.len
                )));
            }
        }
    }
    if let Some(len) = lengths.per_instance
        && !within(instances, len)
    {
        return Err(subject.invalid(format!(
            "the draw with {subject} draws {instances} instances, and the vertex buffers that step once per instance hold {len}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
