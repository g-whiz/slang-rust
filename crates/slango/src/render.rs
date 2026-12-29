use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;
use std::ops::{BitOr, BitOrAssign};
use std::sync::Arc;

use crate::Device;
use crate::Module;
use crate::backend;
use crate::error::{Error, ErrorKind, Result};
use crate::layout::{
    self, Attribute, Binding, CompiledRender, RenderStage, Scalar, UsableRender, Usage,
};
use crate::texture::{ColourFormat, DepthFormat, FormatSupport, TextureFormat};

const CREATE: &str = "create a render pipeline";

/// A render pipeline of a loaded [`Module`](crate::Module), built from one
/// of its vertex entry points and one of its fragment entry points.
///
/// A vertex entry point is a function of the module marked
/// `[shader("vertex")]`, which computes the position of each vertex, and a
/// fragment entry point is one marked `[shader("fragment")]`, which computes
/// the colour of each pixel that a triangle covers. Create a pipeline with
/// [`RenderPipeline::new`], which
/// checks that the device accepts both entry points together, so every error
/// of the pipeline surfaces there. [`RenderPipeline::draw`] draws with it
/// into a [`Texture`](crate::Texture).
///
/// Cloning a render pipeline is cheap and returns another handle to the same
/// pipeline. A render pipeline keeps its [`Device`] alive. With the feature
/// `wgpu`, it holds no object of the Slang compiler, and with the feature
/// `rhi`, it keeps the Slang program that it was created from alive.
///
/// A render pipeline is neither [`Send`] nor [`Sync`]: it and every object
/// created from it stay on the thread that created them, because the crate
/// keeps all the GPU objects of a device on one thread whatever graphics
/// library runs them. A program sends results to other threads as plain
/// data, such as the vector that [`Texture::read`](crate::Texture::read)
/// returns. This program does not compile, because a render pipeline is not
/// `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::RenderPipeline>();
/// ```
///
/// This program does not compile either, because a render pipeline is not
/// `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::RenderPipeline>();
/// ```
///
/// # Examples
///
/// See the example of
/// [`RenderPipeline::new`].
#[derive(Clone)]
pub struct RenderPipeline {
    pub(crate) snapshot: Arc<PipelineSnapshot>,
    pub(crate) device: Device,
    pub(crate) inner: backend::RenderPipeline,
    thread_bound: PhantomData<*const ()>,
}

impl RenderPipeline {
    /// Creates a render pipeline from the vertex entry point named `vertex`
    /// and the fragment entry point named `fragment` of a module, with the
    /// options.
    ///
    /// The pipeline binds every global parameter that either entry point
    /// uses, and takes one vertex buffer for each vertex attribute that the
    /// vertex entry point uses. The creation checks the entry points and the
    /// options first, then creates everything that a draw needs on the
    /// device, so every error of the pipeline surfaces here.
    ///
    /// The driver compiles the shaders of the pipeline here, which takes
    /// milliseconds or more. Create each pipeline once, when the program
    /// starts or loads a changed shader, and keep it for every frame.
    ///
    /// # Examples
    ///
    /// This example loads a module with a vertex and a fragment entry point
    /// and creates a render pipeline from them that draws into a
    /// `Bgra8Unorm` target with a depth target and discards the triangles
    /// that face away. It needs a GPU driver or a software driver at run
    /// time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{
    ///     ColourFormat, CullMode, DepthFormat, Device, DeviceOptions, RenderPipeline,
    ///     RenderPipelineOptions,
    /// };
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module_from_source(
    ///     "triangle",
    ///     r#"
    ///         struct VOut { float4 position : SV_Position; float3 colour : COLOR; };
    ///
    ///         [shader("vertex")]
    ///         VOut vsMain(float2 position : POSITION, float3 colour : COLOR)
    ///         {
    ///             VOut output;
    ///             output.position = float4(position, 0.0, 1.0);
    ///             output.colour = colour;
    ///             return output;
    ///         }
    ///
    ///         [shader("fragment")]
    ///         float4 fsMain(VOut input) : SV_Target { return float4(input.colour, 1.0); }
    ///     "#,
    /// )?;
    /// let options = RenderPipelineOptions::default()
    ///     .with_colour_format(ColourFormat::Bgra8Unorm)
    ///     .with_depth_format(DepthFormat::Depth32Float)
    ///     .with_cull_mode(CullMode::Back);
    /// let pipeline = RenderPipeline::new(&module, "vsMain", "fsMain", &options)?;
    /// # drop(pipeline);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of these kinds:
    ///
    /// - [`ErrorKind::NotFound`] when the module has no vertex entry point
    ///   named `vertex` or no fragment entry point named `fragment`.
    /// - [`ErrorKind::InvalidArgument`] when `instance_attributes` names no
    ///   vertex attribute of the vertex entry point, when either entry point
    ///   uses two parameters with one path, as [`Device::load_module`]
    ///   describes, or when the two use different parameters with one path,
    ///   such as a constant buffer `p` of each. A global parameter that both
    ///   use is one parameter.
    /// - [`ErrorKind::UnsupportedParameter`] when either entry point has a
    ///   parameter of a kind that this crate does not support, `uniform`
    ///   parameters of its own, which a render pipeline does not accept, or uses
    ///   an acceleration structure, a pointer, or cooperative vectors, which
    ///   only a kernel takes. For an entry point that has such `uniform`
    ///   parameters and uses two parameters with one path, the kind is
    ///   [`ErrorKind::InvalidArgument`]. On Direct3D 12, a pointer that the entry
    ///   point or its module declares is enough, and cooperative vectors that
    ///   meet no matrix are plain vectors, which the pipeline accepts. With
    ///   the feature `wgpu`, it is also returned when either entry point
    ///   reaches a resource through a handle of a
    ///   [`ResourceTable`](crate::ResourceTable).
    /// - [`ErrorKind::Compile`] when Slang failed on either entry point while
    ///   the module was loaded.
    ///   [`Error::diagnostics`](crate::Error::diagnostics) returns the messages
    ///   of Slang, which the text of the error holds as well.
    /// - [`ErrorKind::UnsupportedShader`], with the feature `wgpu` only, when
    ///   wgpu rejects the compiled form of either entry point, or the two
    ///   together, such as when the outputs of the vertex entry point do not
    ///   match the inputs of the fragment entry point. The source error
    ///   carries the text of wgpu.
    /// - [`ErrorKind::Unsupported`] when the device cannot draw into the colour
    ///   format, or cannot blend with it for [`Blend::Alpha`].
    /// - [`ErrorKind::Backend`] when the backend reports another error while
    ///   it creates the pipeline.
    ///
    /// With the feature `rhi`, it also returns an [`Error`] of these kinds:
    ///
    /// - [`ErrorKind::UnsupportedParameter`] when a vertex attribute has no
    ///   semantic, which Direct3D 12 matches attributes by, or when a used
    ///   resource sits inside a structure that is not the element of a
    ///   constant buffer or a parameter block, or a used constant buffer has
    ///   an element that is not a structure.
    /// - [`ErrorKind::InvalidArgument`] when the vertex attributes need more
    ///   vertex streams or input elements than the device allows.
    /// - [`ErrorKind::Compile`] when slang-rhi cannot compile the two entry
    ///   points together or create the pipeline from them, such as on
    ///   Direct3D 12 for entry points that use both a `ConstantBuffer` and a
    ///   global `uniform`, through a defect of slang-rhi. The same defect gave a
    ///   kernel wrong values without an error. From the cause, a draw can read
    ///   wrong values too, but this was not observed.
    ///   [Choosing a backend](crate#choosing-a-backend) says what to write
    ///   instead.
    /// - [`ErrorKind::Unsupported`] on a device of the type `DeviceType::Cuda`
    ///   or `DeviceType::Cpu`, which has no render pipelines, and when an
    ///   entry point reaches a resource through a handle and
    ///   [`Device::supports_bindless`](crate::Device::supports_bindless)
    ///   returns `false`.
    pub fn new(
        module: &Module,
        vertex: &str,
        fragment: &str,
        options: &RenderPipelineOptions,
    ) -> Result<Self> {
        let device = &module.device;
        let names = Names { vertex, fragment };
        let (vertex_record, fragment_record) = select(&module.render, names)?;
        device.backend().check_rendering(CREATE)?;
        let format = TextureFormat::from(options.colour_format);
        let support = if format.is_universal() {
            FormatSupport::RENDER_TARGET | FormatSupport::BLEND
        } else {
            device.backend().format_support(CREATE, format)?
        };
        if let Some(problem) = target_problem(format, options.blend, support) {
            return Err(names.error(ErrorKind::Unsupported, &problem));
        }
        let keys = backend::RenderPipeline::binding_keys(
            &module.inner,
            vertex_record,
            fragment_record,
            names,
        )?;
        let (snapshot, keys) = snapshot(vertex_record, fragment_record, keys, names, options)?;
        let inner = backend::RenderPipeline::create(
            device.backend(),
            &module.inner,
            vertex_record,
            fragment_record,
            names,
            &snapshot,
            &keys,
        )?;
        Ok(Self::from_parts(device, Arc::new(snapshot), inner))
    }

    /// Wraps a pipeline of the backend that `device` created for `snapshot`.
    pub(crate) fn from_parts(
        device: &Device,
        snapshot: Arc<PipelineSnapshot>,
        inner: backend::RenderPipeline,
    ) -> Self {
        Self {
            snapshot,
            device: device.clone(),
            inner,
            thread_bound: PhantomData,
        }
    }

    /// Returns the device that the pipeline belongs to.
    ///
    /// Use it to check a pipeline that another part of a program gives,
    /// because a [`Draw`](crate::Draw) takes only textures and buffers of this
    /// device.
    ///
    /// # Examples
    ///
    /// This example shows that a pipeline names its device and the formats of
    /// its targets. It needs a GPU driver or a software driver at run time, so it
    /// is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{ColourFormat, Device, DeviceOptions, RenderPipeline, RenderPipelineOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module("gradient.slang")?;
    /// let options = RenderPipelineOptions::default().with_colour_format(ColourFormat::Bgra8Unorm);
    /// let pipeline = RenderPipeline::new(&module, "vsMain", "fsMain", &options)?;
    /// assert_eq!(*pipeline.device(), device);
    /// assert_eq!(pipeline.colour_format(), ColourFormat::Bgra8Unorm);
    /// assert_eq!(pipeline.depth_format(), None);
    /// # Ok::<(), slango::Error>(())
    /// ```
    #[must_use]
    pub fn device(&self) -> &Device {
        &self.device
    }

    /// Returns the format of the colour target that the pipeline draws into,
    /// the field [`RenderPipelineOptions::colour_format`] of its options.
    ///
    /// # Examples
    ///
    /// See the example of [`RenderPipeline::device`].
    #[must_use]
    pub fn colour_format(&self) -> ColourFormat {
        self.snapshot.options.colour_format
    }

    /// Returns the format of the depth target that the pipeline needs, the
    /// field [`RenderPipelineOptions::depth_format`] of its options, or `None`
    /// for a pipeline that draws without a depth target.
    ///
    /// # Examples
    ///
    /// See the example of [`RenderPipeline::device`].
    #[must_use]
    pub fn depth_format(&self) -> Option<DepthFormat> {
        self.snapshot.options.depth_format
    }
}

impl fmt::Debug for RenderPipeline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RenderPipeline")
            .field("vertex", &self.snapshot.vertex)
            .field("fragment", &self.snapshot.fragment)
            .field("options", &self.snapshot.options)
            .finish_non_exhaustive()
    }
}

/// The options with which
/// [`RenderPipeline::new`] creates a
/// render pipeline.
///
/// Start from [`RenderPipelineOptions::default`], which draws into an
/// [`Rgba8Unorm`](ColourFormat::Rgba8Unorm) colour target without a depth
/// target, replaces the colour of each pixel, culls no triangle, and steps
/// every vertex attribute once per vertex. Change the options that matter with
/// the methods whose names start with `with_`, or through the fields. The
/// struct is non-exhaustive, so a later version can add options, and a program
/// cannot write it as a struct literal.
///
/// Every pipeline draws a list of triangles, and a triangle whose vertices
/// appear counter-clockwise on the target faces the viewer.
///
/// # Examples
///
/// See the example of
/// [`RenderPipeline::new`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct RenderPipelineOptions {
    /// The format of the colour target. [`ColourFormat::try_from`] gives that
    /// of an existing texture.
    pub colour_format: ColourFormat,
    /// The format of the depth target, or `None` for a pipeline without one.
    /// With a depth target, the pipeline keeps the pixels of the nearest
    /// triangle: it draws a pixel only when its depth is less than the depth
    /// already in the target, and then writes the new depth.
    pub depth_format: Option<DepthFormat>,
    /// How the colour of the fragment entry point combines with the colour
    /// already in the target.
    pub blend: Blend,
    /// Which triangles the pipeline discards by the side they face.
    pub cull_mode: CullMode,
    /// The parameter paths of the vertex attributes that step once per
    /// instance, such as `input.offset` for the field `offset` of the
    /// parameter `input` of the vertex entry point. Every other attribute
    /// steps once per vertex.
    pub instance_attributes: Vec<String>,
}

impl RenderPipelineOptions {
    /// Returns a copy for a colour target of the format `format`.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`RenderPipeline::new`].
    #[must_use]
    pub fn with_colour_format(mut self, format: ColourFormat) -> Self {
        self.colour_format = format;
        self
    }

    /// Returns a copy with a depth target of the format `format`.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`RenderPipeline::new`].
    #[must_use]
    pub fn with_depth_format(mut self, format: DepthFormat) -> Self {
        self.depth_format = Some(format);
        self
    }

    /// Returns a copy that combines colours by `blend`.
    ///
    /// # Examples
    ///
    /// See the example of [`RenderPipelineOptions::with_instance_attributes`].
    #[must_use]
    pub fn with_blend(mut self, blend: Blend) -> Self {
        self.blend = blend;
        self
    }

    /// Returns a copy that discards triangles by `cull_mode`.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`RenderPipeline::new`].
    #[must_use]
    pub fn with_cull_mode(mut self, cull_mode: CullMode) -> Self {
        self.cull_mode = cull_mode;
        self
    }

    /// Returns a copy whose vertex attributes at the parameter paths `paths`
    /// step once per instance, in place of the paths given before.
    ///
    /// # Examples
    ///
    /// ```
    /// use slango::{Blend, RenderPipelineOptions};
    ///
    /// let options = RenderPipelineOptions::default()
    ///     .with_blend(Blend::Alpha)
    ///     .with_instance_attributes(["input.offset", "input.colour"]);
    /// assert_eq!(options.blend, Blend::Alpha);
    /// assert_eq!(options.instance_attributes, ["input.offset", "input.colour"]);
    /// ```
    #[must_use]
    pub fn with_instance_attributes(
        mut self,
        paths: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.instance_attributes = paths.into_iter().map(Into::into).collect();
        self
    }
}

impl Default for RenderPipelineOptions {
    fn default() -> Self {
        Self {
            colour_format: ColourFormat::Rgba8Unorm,
            depth_format: None,
            blend: Blend::default(),
            cull_mode: CullMode::default(),
            instance_attributes: Vec::new(),
        }
    }
}

/// How a render pipeline combines the colour of its fragment entry point
/// with the colour already in the target.
///
/// The enumeration is non-exhaustive, so a later version can add modes, and a
/// `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of
/// [`RenderPipeline::new`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Blend {
    /// The colour of the fragment entry point replaces the colour in the
    /// target.
    #[default]
    Replace,
    /// The colour of the fragment entry point is blended over the colour in
    /// the target by its alpha channel, so an alpha of 0.0 keeps the target
    /// and 1.0 replaces it.
    Alpha,
}

/// Which triangles a render pipeline discards by the side they face.
///
/// A triangle whose vertices appear counter-clockwise on the target faces
/// the viewer. The enumeration is non-exhaustive, so a later version can add
/// modes, and a `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of
/// [`RenderPipeline::new`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CullMode {
    /// The pipeline draws every triangle.
    #[default]
    None,
    /// The pipeline discards the triangles that face away from the viewer.
    Back,
}

/// The owned facts of a render pipeline, which its creation builds the
/// layouts from and which a draw checks its arguments against.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PipelineSnapshot {
    pub(crate) vertex: String,
    pub(crate) fragment: String,
    /// The bindings of both entry points, ordered by the keys of the
    /// backend, which order them by set and binding.
    pub(crate) bindings: Vec<PipelineBinding>,
    /// The vertex attributes of the vertex entry point, ordered by location.
    pub(crate) inputs: Vec<VertexInput>,
    pub(crate) options: RenderPipelineOptions,
    /// Whether an entry point reads the bindless heap.
    pub(crate) uses_heap: bool,
}

/// One binding of a render pipeline with the stages that use it, which are
/// none when neither entry point uses it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PipelineBinding {
    pub(crate) binding: Binding,
    pub(crate) visibility: Stages,
}

/// The shader stages of a render pipeline that use a binding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stages {
    pub(crate) vertex: bool,
    pub(crate) fragment: bool,
}

impl Stages {
    pub(crate) const VERTEX: Self = Self {
        vertex: true,
        fragment: false,
    };
    pub(crate) const FRAGMENT: Self = Self {
        vertex: false,
        fragment: true,
    };
}

impl BitOr for Stages {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self {
            vertex: self.vertex || other.vertex,
            fragment: self.fragment || other.fragment,
        }
    }
}

impl BitOrAssign for Stages {
    fn bitor_assign(&mut self, other: Self) {
        *self = *self | other;
    }
}

/// How often a vertex attribute advances in its vertex buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StepMode {
    Vertex,
    Instance,
}

impl AsRef<Binding> for PipelineBinding {
    fn as_ref(&self) -> &Binding {
        &self.binding
    }
}

/// One vertex attribute of a render pipeline, with its step mode and its
/// vertex buffer slot, which only a used attribute has.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct VertexInput {
    pub(crate) attribute: Attribute,
    pub(crate) step_mode: StepMode,
    pub(crate) slot: Option<u32>,
}

/// The key of each binding of the vertex and of the fragment entry point, in
/// the order of the bindings of each, by which the bindings of the two
/// entry points merge into the bindings of a render pipeline.
pub(crate) struct BindingKeys<K> {
    pub(crate) vertex: Vec<K>,
    pub(crate) fragment: Vec<K>,
}

/// The key of a binding by its set and binding, which identifies the
/// binding on a target that places every binding in a descriptor set, such
/// as SPIR-V, and with which one binding of a set holds one parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SlotKey {
    pub(crate) set: u32,
    pub(crate) index: u32,
}

impl SlotKey {
    pub(crate) fn of(binding: &Binding) -> Self {
        Self {
            set: binding.set,
            index: binding.index,
        }
    }
}

impl fmt::Display for SlotKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "at set {}, binding {}", self.set, self.index)
    }
}

/// The names of the two entry points of a render pipeline, which every error
/// of its creation names.
#[derive(Clone, Copy)]
pub(crate) struct Names<'a> {
    pub(crate) vertex: &'a str,
    pub(crate) fragment: &'a str,
}

impl Names<'_> {
    pub(crate) fn error(self, kind: ErrorKind, problem: &str) -> Error {
        Error::new(kind, CREATE).with_detail(format!(
            "for `{}` and `{}`, {problem}",
            self.vertex, self.fragment
        ))
    }
}

pub(crate) fn stage_word(stage: RenderStage) -> &'static str {
    match stage {
        RenderStage::Vertex => "vertex",
        RenderStage::Fragment => "fragment",
    }
}

/// Returns the usable records of the vertex and the fragment entry point
/// that `names` names, and fails for a name that is no entry point of its
/// stage or a record that holds a rejection.
fn select<'a>(
    records: &'a [CompiledRender],
    names: Names<'_>,
) -> Result<(&'a UsableRender, &'a UsableRender)> {
    let find = |name: &str, stage: RenderStage| {
        records
            .iter()
            .find(|record| record.stage == stage && record.name == name)
            .ok_or_else(|| {
                names.error(
                    ErrorKind::NotFound,
                    &format!(
                        "the module has no {} entry point named `{name}`",
                        stage_word(stage)
                    ),
                )
            })
    };
    let vertex = find(names.vertex, RenderStage::Vertex)?;
    let fragment = find(names.fragment, RenderStage::Fragment)?;
    let usable = |record: &'a CompiledRender| {
        record.usable.as_ref().map_err(|rejection| {
            names
                .error(rejection.kind, &rejection.detail)
                .with_diagnostics(rejection.diagnostics.clone())
        })
    };
    Ok((usable(vertex)?, usable(fragment)?))
}

/// Checks the parameters of both entry points and the options, and returns
/// the snapshot of the pipeline with the key of each of its bindings, in the
/// order of its bindings, all before the backend creates anything.
fn snapshot<K: Ord + fmt::Display>(
    vertex: &UsableRender,
    fragment: &UsableRender,
    keys: BindingKeys<K>,
    names: Names<'_>,
    options: &RenderPipelineOptions,
) -> Result<(PipelineSnapshot, Vec<K>)> {
    for (record, stage, name) in [
        (vertex, RenderStage::Vertex, names.vertex),
        (fragment, RenderStage::Fragment, names.fragment),
    ] {
        if record.layout.immediates.is_some() {
            return Err(names.error(
                ErrorKind::UnsupportedParameter,
                &format!(
                    "the {} entry point `{name}` has `uniform` parameters of its own, which a render pipeline does not support, so declare them as global `uniform` values or in a constant buffer or parameter block",
                    stage_word(stage)
                ),
            ));
        }
        if let Some(path) = layout::used_acceleration_structure(&record.layout.bindings) {
            return Err(names.error(
                ErrorKind::UnsupportedParameter,
                &format!(
                    "the {} entry point `{name}` uses the acceleration structure `{path}`, and slango runs ray queries in compute kernels only",
                    stage_word(stage)
                ),
            ));
        }
        if let Some(path) = backend::unsupported_storage_texture(&record.layout.bindings) {
            return Err(names.error(
                ErrorKind::UnsupportedParameter,
                &format!(
                    "the {} entry point `{name}` uses the read-write texture `{path}`, and a texture that a shader writes needs the feature `rhi` of slango",
                    stage_word(stage)
                ),
            ));
        }
    }
    let inputs = vertex_inputs(&vertex.layout.attributes, names, options)?;
    let (bindings, keys) = merge_bindings(
        &vertex.layout.bindings,
        &fragment.layout.bindings,
        keys,
        names,
    )?;
    if let Some(path) = layout::repeated_path(&bindings, None) {
        return Err(names.error(
            ErrorKind::InvalidArgument,
            &format!(
                "the entry points use two different parameters at the path `{path}`, and a program can set only one of them, so give one of them another name, or declare one global parameter that both entry points use"
            ),
        ));
    }
    let snapshot = PipelineSnapshot {
        vertex: names.vertex.to_owned(),
        fragment: names.fragment.to_owned(),
        bindings,
        inputs,
        options: options.clone(),
        uses_heap: vertex.layout.uses_heap || fragment.layout.uses_heap,
    };
    Ok((snapshot, keys))
}

/// Returns why a pipeline cannot draw with `blend` into a texture of `format`
/// on a device that supports `support` of it, or `None` when it can.
fn target_problem(format: TextureFormat, blend: Blend, support: FormatSupport) -> Option<String> {
    let drawn = if !format.is_drawable(support) {
        "draw into"
    } else if blend == Blend::Alpha && !support.contains(FormatSupport::BLEND) {
        "blend"
    } else {
        return None;
    };
    Some(format!(
        "the device cannot {drawn} a colour target of the format {format:?}"
    ))
}

/// Merges the bindings of the two entry points into one binding for each
/// key, visible to the stages whose metadata reports it used, and returns
/// the merged bindings in the order of their keys, each with its key.
///
/// Both entry points come from one program, so a key that both report holds
/// one parameter with one layout. When it does not, Slang's reflection is
/// inconsistent, and the merge fails with
/// [`ErrorKind::UnsupportedParameter`], as a layout that cannot be used does.
pub(crate) fn merge_bindings<K: Ord + fmt::Display>(
    vertex: &[Binding],
    fragment: &[Binding],
    keys: BindingKeys<K>,
    names: Names<'_>,
) -> Result<(Vec<PipelineBinding>, Vec<K>)> {
    let merged = merge_keyed(
        [
            (vertex, keys.vertex, Stages::VERTEX),
            (fragment, keys.fragment, Stages::FRAGMENT),
        ],
        |problem| names.error(ErrorKind::UnsupportedParameter, &problem),
    )?;
    Ok(merged
        .into_iter()
        .map(|(binding, visibility, key)| {
            (
                PipelineBinding {
                    binding,
                    visibility,
                },
                key,
            )
        })
        .unzip())
}

/// Merges the bindings of the entry points of a pipeline, each list with
/// the key of each of its bindings and the visibility `V` of its entry
/// point, into one binding for each key, visible to the entry points whose
/// metadata reports it used, and returns the merged bindings in the order of
/// their keys, each with its visibility and its key. A merged binding is
/// used when an entry point uses it.
///
/// When two bindings of one key differ in path or resource, the merge fails
/// with the error that `conflict` makes of the text of the problem.
pub(crate) fn merge_keyed<'b, K, V>(
    entries: impl IntoIterator<Item = (&'b [Binding], Vec<K>, V)>,
    conflict: impl Fn(String) -> Error,
) -> Result<Vec<(Binding, V, K)>>
where
    K: Ord + fmt::Display,
    V: Copy + Default + PartialEq + BitOrAssign,
{
    let mut merged: BTreeMap<K, (Binding, V)> = BTreeMap::new();
    for (bindings, keys, seen_by) in entries {
        for (binding, key) in bindings.iter().zip(keys) {
            let visibility = if binding.usage == Usage::Used {
                seen_by
            } else {
                V::default()
            };
            match merged.get_mut(&key) {
                Some((existing, existing_visibility)) => {
                    if existing.path != binding.path || existing.resource != binding.resource {
                        return Err(conflict(format!(
                            "Slang reports the parameters `{}` and `{}` {key} with different layouts",
                            existing.path, binding.path
                        )));
                    }
                    *existing_visibility |= visibility;
                }
                None => {
                    merged.insert(key, (binding.clone(), visibility));
                }
            }
        }
    }
    Ok(merged
        .into_iter()
        .map(|(key, (mut binding, visibility))| {
            binding.usage = if visibility == V::default() {
                Usage::Unused
            } else {
                Usage::Used
            };
            (binding, visibility, key)
        })
        .collect())
}

/// Returns the vertex attributes ordered by location, each with its format,
/// its step mode from `instance_attributes`, and, when the vertex entry
/// point uses it, the next vertex buffer slot.
///
/// A path in `instance_attributes` must name an attribute of the vertex
/// entry point, used or not.
fn vertex_inputs(
    attributes: &[Attribute],
    names: Names<'_>,
    options: &RenderPipelineOptions,
) -> Result<Vec<VertexInput>> {
    if let Some(path) = options
        .instance_attributes
        .iter()
        .find(|path| !attributes.iter().any(|attribute| &attribute.path == *path))
    {
        return Err(names.error(
            ErrorKind::InvalidArgument,
            &format!(
                "`instance_attributes` names `{path}`, which is no vertex attribute of the vertex entry point `{}`",
                names.vertex
            ),
        ));
    }
    let mut sorted: Vec<&Attribute> = attributes.iter().collect();
    sorted.sort_by_key(|attribute| attribute.location);
    let mut next_slot = 0;
    sorted
        .into_iter()
        .map(|attribute| {
            if !vertex_format_supported(attribute.scalar, attribute.components) {
                return Err(names.error(
                    ErrorKind::UnsupportedParameter,
                    &format!(
                        "Slang reports the vertex attribute `{}` with a type that no vertex format holds",
                        attribute.path
                    ),
                ));
            }
            let step_mode = if options.instance_attributes.contains(&attribute.path) {
                StepMode::Instance
            } else {
                StepMode::Vertex
            };
            let slot = (attribute.usage == Usage::Used).then(|| {
                let slot = next_slot;
                next_slot += 1;
                slot
            });
            Ok(VertexInput {
                attribute: attribute.clone(),
                step_mode,
                slot,
            })
        })
        .collect()
}

/// Returns whether a vertex format holds an attribute of a scalar type with
/// a number of components, which is true for 1 to 4 components of `float`,
/// `int`, and `uint`.
pub(crate) fn vertex_format_supported(scalar: Scalar, components: u32) -> bool {
    matches!(scalar, Scalar::Float32 | Scalar::Int32 | Scalar::Uint32)
        && (1..=4).contains(&components)
}

#[cfg(test)]
mod tests;
