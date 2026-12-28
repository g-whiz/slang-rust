use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;

use crate::Device;
use crate::Module;
use crate::acceleration::Tlas;
use crate::backend;
use crate::buffer::Buffer;
use crate::call::{
    Argument, CallArgument, Given, Heap, Parameters, Plan, Subject, attach, attached,
    buffer_argument, check_arguments, finish, insert, sampler_argument, texture_argument,
    tlas_argument,
};
use crate::error::{Error, ErrorKind, Result};
use crate::layout::{Binding, CompiledRayTracing, RayTracingLayout, RayTracingStage};
use crate::marshal::{self, Element, Value};
use crate::render::merge_keyed;
use crate::resource_table::{ResourceHandle, ResourceTable};
use crate::sampler::Sampler;
use crate::texture::Texture;

mod flags;
mod record;

pub use flags::{BuiltInIntersection, RayTracingPipelineFlags};
use flags::{check_geometry_settings, check_traced_geometry};

pub(crate) const CREATE: &str = "create a ray tracing pipeline";

/// The largest number of rays of one dispatch, the product of its three
/// extents.
///
/// Vulkan bounds the product by a limit that slang-rhi does not report, and
/// Direct3D 12 by 2^30, so the crate takes the smallest value that a tested
/// Vulkan adapter reports.
pub(crate) const MAX_RAYS: u64 = 1 << 26;

/// The largest size of the hit attributes of a pipeline in bytes, which
/// Direct3D 12 allows and every Vulkan device supports.
const MAX_ATTRIBUTE_SIZE: u32 = 32;

/// A named hit group of a ray tracing pipeline: the entry points that run
/// when a ray hits a geometry whose record in the shader table is the group.
///
/// A group names at least one of a closest-hit, an any-hit, and an
/// intersection entry point. A group for a geometry of triangles names a
/// closest-hit or an any-hit entry point or both, and a group for a geometry
/// of boxes also names the intersection entry point that decides where a ray
/// hits what a box holds. A group for a geometry of spheres or of linear swept
/// spheres names a closest-hit or an any-hit entry point or both, and
/// [`RayTracingPipelineBuilder::built_in_intersection`] gives it the
/// intersection. The pipeline cannot see which geometry a group serves, so a
/// group without the intersection of the geometry that reaches it is not valid
/// use of the graphics API.
///
/// # Examples
///
/// See the example of [`RayTracingPipelineBuilder::build`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct HitGroup {
    name: String,
    closest_hit: Option<String>,
    any_hit: Option<String>,
    intersection: Option<String>,
}

impl HitGroup {
    /// Creates a hit group named `name` with no entry point.
    ///
    /// The name differs from the name of every other hit group of the
    /// pipeline and of every entry point that the pipeline names.
    ///
    /// # Examples
    ///
    /// See the example of [`RayTracingPipelineBuilder::build`].
    #[must_use]
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            closest_hit: None,
            any_hit: None,
            intersection: None,
        }
    }

    /// Returns the group with the closest-hit entry point named `name`,
    /// which runs for the nearest hit of a ray.
    ///
    /// # Examples
    ///
    /// See the example of [`RayTracingPipelineBuilder::build`].
    #[must_use]
    pub fn with_closest_hit(self, name: &str) -> Self {
        Self {
            closest_hit: Some(name.to_owned()),
            ..self
        }
    }

    /// Returns the group with the any-hit entry point named `name`, which
    /// runs for each hit of a geometry that is not opaque and can ignore the
    /// hit.
    ///
    /// # Examples
    ///
    /// See the example of [`RayTracingPipelineBuilder::build`].
    #[must_use]
    pub fn with_any_hit(self, name: &str) -> Self {
        Self {
            any_hit: Some(name.to_owned()),
            ..self
        }
    }

    /// Returns the group with the intersection entry point named `name`,
    /// which runs for each box of a geometry of boxes that a ray enters and
    /// reports where the ray hits.
    ///
    /// # Examples
    ///
    /// See the example of [`RayTracingPipelineBuilder::build`].
    #[must_use]
    pub fn with_intersection(self, name: &str) -> Self {
        Self {
            intersection: Some(name.to_owned()),
            ..self
        }
    }

    /// Returns the name of the group.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn closest_hit(&self) -> Option<&str> {
        self.closest_hit.as_deref()
    }

    pub(crate) fn any_hit(&self) -> Option<&str> {
        self.any_hit.as_deref()
    }

    pub(crate) fn intersection(&self) -> Option<&str> {
        self.intersection.as_deref()
    }

    /// Returns each entry point that the group names, with its stage, in
    /// the order closest-hit, any-hit, and intersection.
    pub(crate) fn entry_points(&self) -> impl Iterator<Item = (&str, RayTracingStage)> {
        [
            (self.closest_hit(), RayTracingStage::ClosestHit),
            (self.any_hit(), RayTracingStage::AnyHit),
            (self.intersection(), RayTracingStage::Intersection),
        ]
        .into_iter()
        .filter_map(|(name, stage)| name.map(|name| (name, stage)))
    }
}

/// The builder of a [`RayTracingPipeline`] of a [`Module`](crate::Module),
/// which [`RayTracingPipeline::builder`]
/// returns.
///
/// Name the ray generation, miss, and callable entry points and the hit
/// groups of the pipeline, state the largest sizes of its ray payload and
/// its hit attributes, and create the pipeline with
/// [`RayTracingPipelineBuilder::build`]. Each list keeps the order of the
/// calls that add to it, which is the order of its records in the shader
/// table of the pipeline.
///
/// It is a builder and takes no options struct, because three things have no
/// default that would be right: a pipeline without a ray generation entry point
/// runs nothing, and Slang does not report the two sizes, so a guess would be
/// invalid use of the graphics API without an error.
///
/// The builder borrows its module, so it is neither [`Send`] nor [`Sync`].
///
/// # Examples
///
/// See the example of [`RayTracingPipelineBuilder::build`].
#[must_use]
pub struct RayTracingPipelineBuilder<'m> {
    module: &'m Module,
    lists: Lists,
}

/// What the setters of a [`RayTracingPipelineBuilder`] collect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Lists {
    pub(crate) ray_generation: Vec<String>,
    pub(crate) miss: Vec<String>,
    pub(crate) callable: Vec<String>,
    pub(crate) hit_groups: Vec<HitGroup>,
    /// The built-in intersections, each with the name of its hit group, which
    /// has at most one.
    pub(crate) built_in_intersections: Vec<(String, BuiltInIntersection)>,
    pub(crate) flags: RayTracingPipelineFlags,
    pub(crate) max_payload_size: Option<u32>,
    pub(crate) max_attribute_size: Option<u32>,
    pub(crate) max_recursion: u32,
}

impl Default for Lists {
    fn default() -> Self {
        Self {
            ray_generation: Vec::new(),
            miss: Vec::new(),
            callable: Vec::new(),
            hit_groups: Vec::new(),
            built_in_intersections: Vec::new(),
            flags: RayTracingPipelineFlags::empty(),
            max_payload_size: None,
            max_attribute_size: None,
            max_recursion: 1,
        }
    }
}

impl RayTracingPipelineBuilder<'_> {
    /// Adds the ray generation entry point named `name`, a function of the
    /// module marked `[shader("raygeneration")]`, which runs once for each
    /// ray of a trace.
    ///
    /// A pipeline has at least one. [`RayTracingPipeline::trace`] names the
    /// one that a trace runs.
    ///
    /// # Examples
    ///
    /// See the example of [`RayTracingPipelineBuilder::build`].
    pub fn ray_generation(mut self, name: &str) -> Self {
        self.lists.ray_generation.push(name.to_owned());
        self
    }

    /// Adds the miss entry point named `name`, a function of the module
    /// marked `[shader("miss")]`, which runs for a ray that hits nothing.
    ///
    /// The position of the miss entry point among the miss entry points of
    /// the builder, from 0, is the index of the miss record that `TraceRay`
    /// selects with its argument `MissShaderIndex`.
    ///
    /// # Examples
    ///
    /// See the example of [`RayTracingPipelineBuilder::build`].
    pub fn miss(mut self, name: &str) -> Self {
        self.lists.miss.push(name.to_owned());
        self
    }

    /// Adds the callable entry point named `name`, a function of the module
    /// marked `[shader("callable")]`.
    ///
    /// The position of the callable entry point among the callable entry
    /// points of the builder, from 0, is the index that `CallShader` takes.
    ///
    /// # Examples
    ///
    /// See the example of [`RayTracingPipelineBuilder::build`].
    pub fn callable(mut self, name: &str) -> Self {
        self.lists.callable.push(name.to_owned());
        self
    }

    /// Adds the hit group `group`.
    ///
    /// The position of the group among the hit groups of the builder, from
    /// 0, is the index of its record in the shader table. A ray selects the
    /// record at the offset of the hit group of the instance that it hits,
    /// plus `RayContributionToHitGroupIndex` and the index of the geometry
    /// times `MultiplierForGeometryContributionToHitGroupIndex`, which are
    /// arguments of `TraceRay`.
    ///
    /// # Examples
    ///
    /// See the example of [`RayTracingPipelineBuilder::build`].
    pub fn hit_group(mut self, group: HitGroup) -> Self {
        self.lists.hit_groups.push(group);
        self
    }

    /// Gives the hit group named `hit_group` the intersection `intersection`,
    /// which the graphics API computes.
    ///
    /// A hit group for a geometry of spheres or of linear swept spheres needs
    /// it, beside a closest-hit or an any-hit entry point of its own, and names
    /// no intersection entry point. [`RayTracingPipelineBuilder::flags`] sets
    /// the flag of the same geometry. The builder can add the hit group before
    /// or after this call. A hit group takes one built-in intersection, so
    /// [`RayTracingPipelineBuilder::build`] fails with
    /// [`ErrorKind::InvalidArgument`] when two calls name the same one.
    ///
    /// The shader and the instances choose the hit group that a ray reaches, so
    /// the crate does not detect a sphere or a swept sphere that a ray reaches
    /// through a hit group without the matching built-in intersection. That is
    /// not valid use of the graphics API. Match the
    /// [offset](crate::Instance::with_hit_group_offset) of each instance and
    /// the arguments of `TraceRay` to the hit groups.
    ///
    /// # Examples
    ///
    /// This example creates a pipeline whose hit group `spheres` serves the
    /// geometry of [`BlasGeometry::spheres`](crate::BlasGeometry::spheres). Its
    /// module names the ray generation entry point `rayGen`, the miss entry
    /// point `miss`, and the closest-hit entry point `sphereHit`. The pipeline
    /// needs a device that offers spheres, so the example is compiled but not
    /// run:
    ///
    /// ```no_run
    /// use slango::{
    ///     BuiltInIntersection, HitGroup, Module, RayTracingPipeline, RayTracingPipelineFlags,
    /// };
    ///
    /// fn pipeline(module: &Module) -> slango::Result<RayTracingPipeline> {
    ///     RayTracingPipeline::builder(module)
    ///         .ray_generation("rayGen")
    ///         .miss("miss")
    ///         .hit_group(HitGroup::new("spheres").with_closest_hit("sphereHit"))
    ///         .built_in_intersection("spheres", BuiltInIntersection::Spheres)
    ///         .flags(RayTracingPipelineFlags::SPHERES)
    ///         .max_payload_size(16)
    ///         .max_attribute_size(8)
    ///         .build()
    /// }
    /// # let _ = pipeline;
    /// ```
    pub fn built_in_intersection(
        mut self,
        hit_group: &str,
        intersection: BuiltInIntersection,
    ) -> Self {
        self.lists
            .built_in_intersections
            .push((hit_group.to_owned(), intersection));
        self
    }

    /// Sets the kinds of geometry that the pipeline can trace beside triangles
    /// and boxes, in place of the earlier ones, which are none by default.
    ///
    /// Each flag needs its feature of the device, which
    /// [`Device::ray_tracing_support`] reports, and
    /// [`Trace::dispatch`] and [`Trace::record`] refuse geometry whose flag the
    /// pipeline lacks. A flag can make every trace of the pipeline slower, so
    /// set only those that the program traces.
    ///
    /// # Examples
    ///
    /// This example creates a pipeline that traces opacity micromaps where the
    /// device offers them. Its module names the ray generation entry point
    /// `rayGen` and the miss entry point `miss`. It needs a GPU driver with ray
    /// tracing at run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Device, Module, RayTracingPipeline, RayTracingPipelineFlags};
    ///
    /// fn pipeline(device: &Device, module: &Module) -> slango::Result<RayTracingPipeline> {
    ///     let flags = if device.ray_tracing_support().opacity_micromaps() {
    ///         RayTracingPipelineFlags::OPACITY_MICROMAPS
    ///     } else {
    ///         RayTracingPipelineFlags::empty()
    ///     };
    ///     RayTracingPipeline::builder(module)
    ///         .ray_generation("rayGen")
    ///         .miss("miss")
    ///         .flags(flags)
    ///         .max_payload_size(16)
    ///         .max_attribute_size(8)
    ///         .build()
    /// }
    /// # let _ = pipeline;
    /// ```
    pub fn flags(mut self, flags: RayTracingPipelineFlags) -> Self {
        self.lists.flags = flags;
        self
    }

    /// Sets the largest size in bytes of the ray payload, the structure that
    /// `TraceRay` passes to the entry points that a ray runs, which every
    /// pipeline states.
    ///
    /// The size is at least 4 and a multiple of 4. Slang reports no size of
    /// a payload, so the crate cannot check that the payload structures of
    /// the entry points fit, and a size smaller than the largest of them is
    /// not valid use of the graphics API.
    ///
    /// On Direct3D 12, the DirectX Shader Compiler takes a ray payload only
    /// from a structure with the attribute `[raypayload]` and an access
    /// qualifier on each field, such as
    /// `float4 colour : read(caller) : write(closesthit, miss);`.
    ///
    /// On CUDA, a payload structure of 9 to 15 values of 32 bits needs padding
    /// to exactly 16 values, and one of 17 to 31 values needs padding to
    /// exactly 32. The program adds the padding as fields of the structure and
    /// states the padded size here, because Slang passes 16 or 32 values to
    /// OptiX for such a structure. With a smaller size here, the creation of
    /// the pipeline fails with the kind [`ErrorKind::Compile`]. A structure
    /// without the padding is not detected, and a trace may then read and
    /// write other memory of the shader.
    ///
    /// # Examples
    ///
    /// See the example of [`RayTracingPipelineBuilder::build`].
    pub fn max_payload_size(mut self, bytes: u32) -> Self {
        self.lists.max_payload_size = Some(bytes);
        self
    }

    /// Sets the largest size in bytes of the hit attributes, the structure
    /// that an intersection entry point reports with a hit, which every
    /// pipeline states.
    ///
    /// The size is from 4 to 32 and a multiple of 4. The attributes of a
    /// triangle, its two barycentric coordinates, take 8 bytes. Slang
    /// reports no size of hit attributes, so a size smaller than the largest
    /// attribute structure of the entry points is not valid use of the
    /// graphics API, which the crate does not detect.
    ///
    /// # Examples
    ///
    /// See the example of [`RayTracingPipelineBuilder::build`].
    pub fn max_attribute_size(mut self, bytes: u32) -> Self {
        self.lists.max_attribute_size = Some(bytes);
        self
    }

    /// Sets the largest depth of recursion of the rays of the pipeline,
    /// which is 1 by default.
    ///
    /// With 1, the ray generation entry point traces rays, and the entry
    /// points that a ray runs trace none. With 2, a closest-hit or miss
    /// entry point can trace one more level of rays.
    ///
    /// The crate passes the depth unchecked, because slang-rhi does not
    /// report the limit of the device. A depth above that limit is not valid
    /// use of the graphics API, which neither this crate nor slang-rhi
    /// detects. Every Vulkan device allows at least 1, and Direct3D 12
    /// allows 31.
    ///
    /// # Examples
    ///
    /// See the example of [`RayTracingPipelineBuilder::build`].
    pub fn max_recursion(mut self, depth: u32) -> Self {
        self.lists.max_recursion = depth;
        self
    }

    /// Creates the ray tracing pipeline and its shader table on the device
    /// of the module.
    ///
    /// The pipeline binds every global parameter that one of its entry
    /// points uses. The creation checks the lists and the sizes of the
    /// builder first, then creates everything that a trace needs, so every
    /// error of the pipeline surfaces here.
    ///
    /// # Examples
    ///
    /// This example creates a pipeline whose ray generation entry point
    /// traces one ray along the z axis for each element of a buffer against
    /// the top-level structure `scene`, with one miss entry point and the
    /// hit group `triangles` of one closest-hit entry point, and traces 64
    /// rays. It needs a GPU driver with ray tracing and the feature `rhi` at
    /// run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Buffer, Device, DeviceOptions, HitGroup, RayTracingPipeline, Tlas};
    ///
    /// fn trace(device: &Device, scene: &Tlas) -> slango::Result<Vec<f32>> {
    ///     let module = device.load_module_from_source(
    ///         "trace",
    ///         r#"
    ///             [raypayload]
    ///             struct Payload { float distance : read(caller) : write(closesthit, miss); };
    ///
    ///             RaytracingAccelerationStructure scene;
    ///             RWStructuredBuffer<float> distances;
    ///
    ///             [shader("raygeneration")]
    ///             void rayGen()
    ///             {
    ///                 uint index = DispatchRaysIndex().x;
    ///                 RayDesc ray = { float3(index, 0.5, 0.0), 0.0, float3(0.0, 0.0, 1.0), 100.0 };
    ///                 Payload payload;
    ///                 TraceRay(scene, RAY_FLAG_NONE, 0xFF, 0, 1, 0, ray, payload);
    ///                 distances[index] = payload.distance;
    ///             }
    ///
    ///             [shader("miss")]
    ///             void miss(inout Payload payload) { payload.distance = -1.0; }
    ///
    ///             [shader("closesthit")]
    ///             void hit(inout Payload payload, in BuiltInTriangleIntersectionAttributes attributes)
    ///             {
    ///                 payload.distance = RayTCurrent();
    ///             }
    ///         "#,
    ///     )?;
    ///     let pipeline = RayTracingPipeline::builder(&module)
    ///         .ray_generation("rayGen")
    ///         .miss("miss")
    ///         .hit_group(HitGroup::new("triangles").with_closest_hit("hit"))
    ///         .max_payload_size(4)
    ///         .max_attribute_size(8)
    ///         .build()?;
    ///     let distances = Buffer::<f32>::zeroed(device, 64)?;
    ///     pipeline
    ///         .trace("rayGen")
    ///         .tlas("scene", scene)
    ///         .bind("distances", &distances)
    ///         .dispatch([64, 1, 1])?;
    ///     distances.read()
    /// }
    /// # let _ = trace;
    /// # let _ = DeviceOptions::default();
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of these kinds:
    ///
    /// - [`ErrorKind::InvalidArgument`], before any work reaches the
    ///   device, when the builder has no ray generation entry point, a list
    ///   names an entry point twice, two hit groups have one name, a hit
    ///   group has an empty name, a name with a NUL byte, or no entry point,
    ///   [`RayTracingPipelineBuilder::max_payload_size`] or
    ///   [`RayTracingPipelineBuilder::max_attribute_size`] was not called or
    ///   was given a size out of its range, the lists name one name in two
    ///   stages, which Direct3D 12 and slang-rhi cannot tell apart, a hit
    ///   group has the name of an entry point of the pipeline, or a named
    ///   entry point uses two global parameters with one path, as
    ///   [`Device::load_module`] describes. It is also the kind when
    ///   [`RayTracingPipelineBuilder::flags`] was given a bit that
    ///   [`RayTracingPipelineFlags`] does not define, or when
    ///   [`RayTracingPipelineBuilder::built_in_intersection`] names a hit
    ///   group twice, no hit group of the builder, or one with an intersection
    ///   entry point, or the builder lacks the flag of its geometry.
    /// - [`ErrorKind::NotFound`] when a name is no entry point of the module
    ///   of the stage of its place.
    /// - [`ErrorKind::Unsupported`] with the feature `wgpu`, after the
    ///   checks of the lists and the sizes, and with the feature `rhi` when
    ///   the device offers no ray tracing pipelines or lacks the feature of a
    ///   flag, or when an entry point reaches a resource through a handle of a
    ///   [`ResourceTable`](crate::ResourceTable) and
    ///   [`Device::supports_bindless`](crate::Device::supports_bindless)
    ///   returns `false`.
    /// - [`ErrorKind::UnsupportedParameter`] when a named entry point has a
    ///   `uniform` parameter of its own or uses a buffer of the shader record,
    ///   which the shader table does not write, or a push-constant buffer,
    ///   which a trace does not write, or cooperative vectors, which only a
    ///   kernel takes, or a parameter of a kind that this crate does not
    ///   support. On Direct3D 12, cooperative vectors that meet no matrix are
    ///   plain vectors, which the pipeline accepts. On a CUDA device, it is also
    ///   the kind when a global parameter leads to a resource in memory, as
    ///   [`Module::kernel`](crate::Module::kernel) describes.
    /// - [`ErrorKind::Compile`] when Slang failed on a named entry point
    ///   while the module was loaded, or slang-rhi cannot compile the entry
    ///   points together or create the pipeline from them.
    /// - [`ErrorKind::Backend`] when slang-rhi reports another error while it
    ///   creates the pipeline or its shader table.
    pub fn build(self) -> Result<RayTracingPipeline> {
        RayTracingPipeline::create(self)
    }
}

impl fmt::Debug for RayTracingPipelineBuilder<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RayTracingPipelineBuilder")
            .field("lists", &self.lists)
            .finish_non_exhaustive()
    }
}

/// A ray tracing pipeline of a loaded [`Module`](crate::Module) with its
/// shader table.
///
/// Create one with
/// [`RayTracingPipeline::builder`],
/// and trace rays with it with [`RayTracingPipeline::trace`]. The shader
/// table holds one record for each ray generation, miss, and callable entry
/// point and for each hit group of the builder, in the order of the builder,
/// and writes no parameter of a record.
///
/// Cloning a pipeline is cheap and returns another handle to the same
/// pipeline. A pipeline keeps its [`Device`] alive. A pipeline exists only
/// with the feature `rhi`, because the feature `wgpu` creates none.
///
/// A pipeline is neither [`Send`] nor [`Sync`]: it and every object created
/// from it stay on the thread that created them, because the crate keeps
/// all the GPU objects of a device on one thread whatever graphics library
/// runs them. This program does not compile, because a pipeline is not
/// `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::RayTracingPipeline>();
/// ```
///
/// This program does not compile either, because a pipeline is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::RayTracingPipeline>();
/// ```
///
/// # Examples
///
/// See the example of [`RayTracingPipelineBuilder::build`].
#[derive(Clone)]
pub struct RayTracingPipeline {
    snapshot: Arc<RayTracingSnapshot>,
    device: Device,
    inner: backend::RayTracingPipeline,
    thread_bound: PhantomData<*const ()>,
}

/// The owned facts of a ray tracing pipeline, which its creation builds the
/// pipeline and its shader table from and which a trace checks its
/// arguments against.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RayTracingSnapshot {
    pub(crate) ray_generation: Vec<String>,
    pub(crate) miss: Vec<String>,
    pub(crate) callable: Vec<String>,
    pub(crate) hit_groups: Vec<HitGroup>,
    /// The built-in intersections, each with the name of its hit group.
    pub(crate) built_in_intersections: Vec<(String, BuiltInIntersection)>,
    pub(crate) flags: RayTracingPipelineFlags,
    /// The stage and the name of each entry point that the pipeline
    /// composes, each once, in the order in which the lists and the hit
    /// groups first name them.
    pub(crate) entry_points: Vec<(RayTracingStage, String)>,
    pub(crate) limits: Limits,
    /// The bindings of the entry points, ordered by the keys of the
    /// backend, each used when one entry point uses it.
    pub(crate) bindings: Vec<Binding>,
    /// Whether an entry point reads the bindless heap.
    pub(crate) uses_heap: bool,
}

/// The checked sizes and the recursion of a ray tracing pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Limits {
    pub(crate) payload_size: u32,
    pub(crate) attribute_size: u32,
    pub(crate) recursion: u32,
}

impl RayTracingPipeline {
    /// Starts a ray tracing pipeline of the entry points of ray tracing
    /// stages of `module`, which the returned builder names before it
    /// creates the pipeline.
    ///
    /// The driver compiles the shaders of the pipeline in
    /// [`RayTracingPipelineBuilder::build`], which takes milliseconds or more.
    /// Create each pipeline once and keep it for every trace.
    ///
    /// With the feature `rhi`, the load of a module records every entry point of the
    /// stages ray generation, miss, closest-hit, any-hit, intersection, and
    /// callable. With the feature `wgpu`, the load ignores them, and
    /// [`RayTracingPipelineBuilder::build`] returns an error of kind
    /// [`ErrorKind::Unsupported`].
    ///
    /// # Examples
    ///
    /// See the example of [`RayTracingPipelineBuilder::build`].
    pub fn builder(module: &Module) -> RayTracingPipelineBuilder<'_> {
        RayTracingPipelineBuilder {
            module,
            lists: Lists::default(),
        }
    }

    /// Checks the builder, then creates the pipeline on the device.
    fn create(builder: RayTracingPipelineBuilder<'_>) -> Result<Self> {
        let limits = check_lists(&builder.lists)?;
        let module = builder.module;
        let device = &module.device;
        device.backend().check_ray_tracing_pipelines(CREATE)?;
        device
            .backend()
            .check_geometry_features(builder.lists.flags, CREATE)?;
        let entry_points = select(&module.ray_tracing, &builder.lists)?;
        let layouts = usable(&entry_points)?;
        let merged = merge_keyed(
            layouts.iter().map(|layout| {
                let keys = backend::RayTracingPipeline::binding_keys(layout);
                (layout.bindings.as_slice(), keys, true)
            }),
            |problem| Error::new(ErrorKind::UnsupportedParameter, CREATE).with_detail(problem),
        )?;
        let Lists {
            ray_generation,
            miss,
            callable,
            hit_groups,
            built_in_intersections,
            flags,
            ..
        } = builder.lists;
        let snapshot = RayTracingSnapshot {
            ray_generation,
            miss,
            callable,
            hit_groups,
            built_in_intersections,
            flags,
            entry_points: entry_points
                .iter()
                .map(|record| (record.stage, record.name.clone()))
                .collect(),
            limits,
            bindings: merged.into_iter().map(|(binding, _, _)| binding).collect(),
            uses_heap: layouts.iter().any(|layout| layout.uses_heap),
        };
        let inner = backend::RayTracingPipeline::create(
            device.backend(),
            &module.inner,
            &snapshot,
            &layouts,
        )?;
        Ok(Self {
            snapshot: Arc::new(snapshot),
            device: device.clone(),
            inner,
            thread_bound: PhantomData,
        })
    }

    /// Starts a trace of rays from the ray generation entry point named
    /// `ray_generation`, to which the returned [`Trace`] adds the arguments
    /// before it dispatches the rays.
    ///
    /// # Examples
    ///
    /// See the example of [`RayTracingPipelineBuilder::build`].
    #[must_use]
    pub fn trace(&self, ray_generation: &str) -> Trace<'_> {
        Trace {
            pipeline: self,
            ray_generation: ray_generation.to_owned(),
            arguments: Vec::new(),
            tables: Vec::new(),
            thread_bound: PhantomData,
        }
    }

    /// Returns the device of the pipeline.
    ///
    /// # Examples
    ///
    /// See the example of [`Buffer::device`](crate::Buffer::device).
    #[must_use]
    pub fn device(&self) -> &Device {
        &self.device
    }
}

impl fmt::Debug for RayTracingPipeline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RayTracingPipeline")
            .field("ray_generation", &self.snapshot.ray_generation)
            .field("miss", &self.snapshot.miss)
            .field("callable", &self.snapshot.callable)
            .field("hit_groups", &self.snapshot.hit_groups)
            .finish_non_exhaustive()
    }
}

/// One trace of rays with a [`RayTracingPipeline`], which collects the
/// arguments of the global parameters of the pipeline and then dispatches
/// the rays.
///
/// Get one from [`RayTracingPipeline::trace`]. Give each global parameter
/// that an entry point of the pipeline uses by its parameter path, as for a
/// [`Call`](crate::Call): [`Trace::set`] sets a plain value, [`Trace::bind`]
/// binds a [`Buffer`], [`Trace::texture`] a [`Texture`], [`Trace::sampler`] a
/// [`Sampler`], [`Trace::tlas`] a [`Tlas`], and [`Trace::handle`] a handle of
/// a [`ResourceTable`] that [`Trace::resources`] attaches. Every setter always succeeds,
/// and a later setter for the same path replaces the earlier one.
/// [`Trace::dispatch`] then checks every argument before any work reaches the
/// GPU, and dispatches the rays. A trace keeps its arguments, so it can
/// dispatch again with the same arguments. A setter takes the path as text
/// that the trace borrows, such as a literal, or as a `String`.
///
/// A trace is neither [`Send`] nor [`Sync`], because the pipeline that it
/// borrows stays on the thread that created its [`Device`]. This program
/// does not compile, because a trace is not `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::Trace<'static>>();
/// ```
///
/// This program does not compile either, because a trace is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::Trace<'static>>();
/// ```
///
/// # Examples
///
/// See the example of [`RayTracingPipelineBuilder::build`].
pub struct Trace<'a> {
    pipeline: &'a RayTracingPipeline,
    ray_generation: String,
    arguments: Vec<(Cow<'a, str>, CallArgument<'a>)>,
    tables: Vec<&'a ResourceTable>,
    thread_bound: PhantomData<*const ()>,
}

impl<'a> Trace<'a> {
    /// Sets the plain value at a parameter path to `value`.
    ///
    /// The dispatch checks that the value matches the Slang type of the
    /// parameter, as [`Call::set`](crate::Call::set) states.
    ///
    /// # Examples
    ///
    /// See the example of [`RayTracingPipelineBuilder::build`].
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
    /// The dispatch checks the buffer as [`Call::bind`](crate::Call::bind)
    /// states, against the device of the pipeline.
    ///
    /// # Examples
    ///
    /// See the example of [`RayTracingPipelineBuilder::build`].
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
    /// `Texture2D` or a `RWTexture2D`.
    ///
    /// The dispatch checks the texture as
    /// [`Call::texture`](crate::Call::texture) states, against the device of
    /// the pipeline.
    ///
    /// # Examples
    ///
    /// See the example of [`Call::texture`](crate::Call::texture), whose
    /// setter works the same way.
    pub fn texture(&mut self, path: impl Into<Cow<'a, str>>, texture: &'a Texture) -> &mut Self {
        let argument = texture_argument(texture, &self.pipeline.device);
        insert(&mut self.arguments, path.into(), argument);
        self
    }

    /// Binds a sampler to the `SamplerState` parameter at a parameter path.
    ///
    /// The dispatch checks that the sampler belongs to the device of the
    /// pipeline.
    ///
    /// # Examples
    ///
    /// See the example of [`Call::texture`](crate::Call::texture), whose
    /// [`Call::sampler`](crate::Call::sampler) works the same way.
    pub fn sampler(&mut self, path: impl Into<Cow<'a, str>>, sampler: &'a Sampler) -> &mut Self {
        let argument = sampler_argument(sampler, &self.pipeline.device);
        insert(&mut self.arguments, path.into(), argument);
        self
    }

    /// Binds a top-level acceleration structure to the
    /// `RaytracingAccelerationStructure` parameter at a parameter path,
    /// which `TraceRay` traces against.
    ///
    /// The dispatch checks that the structure belongs to the device of the
    /// pipeline, that no [`Blas`](crate::Blas) that its instances name was
    /// updated since the last build or update of the structure, and that the
    /// pipeline has the [`RayTracingPipelineFlags`] of the geometry of each of
    /// them. The structure stays alive while the work that reads it runs, even
    /// when the program drops every handle to it after the dispatch.
    ///
    /// # Examples
    ///
    /// See the example of [`RayTracingPipelineBuilder::build`].
    pub fn tlas(&mut self, path: impl Into<Cow<'a, str>>, tlas: &'a Tlas) -> &mut Self {
        let argument = tlas_argument(tlas, &self.pipeline.device);
        insert(&mut self.arguments, path.into(), argument);
        self
    }

    /// Attaches a resource table, whose entries the shaders reach through
    /// handles, as [`Call::resources`](crate::Call::resources) describes.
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

    /// Dispatches `size` rays along the x, y, and z axes from the ray
    /// generation entry point of the trace, which runs once for each ray.
    ///
    /// The size counts rays and not thread groups. An extent of 0 along any
    /// axis runs nothing, after the arguments have been checked. The
    /// dispatch submits the work to the GPU and returns without waiting for
    /// it. [`Buffer::read`] waits for it and returns the results.
    ///
    /// The dispatch needs every global parameter that an entry point of the
    /// pipeline uses, also one that only another ray generation entry point
    /// reaches, because the graphics API binds the parameters of the whole
    /// pipeline.
    ///
    /// # Examples
    ///
    /// See the example of [`RayTracingPipelineBuilder::build`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of these kinds, before any work reaches the GPU
    /// unless the kind is [`ErrorKind::Backend`]:
    ///
    /// - [`ErrorKind::NotFound`] when the ray generation entry point of the
    ///   trace is not one of the pipeline.
    /// - [`ErrorKind::InvalidArgument`] for every refusal of an argument that
    ///   [`Call::dispatch`](crate::Call::dispatch) lists, when a bound
    ///   [`Tlas`], or one in a table that the code can reach, holds spheres,
    ///   linear swept spheres, or opacity micromaps and the pipeline lacks the
    ///   flag of [`RayTracingPipelineBuilder::flags`] for them, or when an
    ///   extent of `size` is larger than the largest number of thread groups of
    ///   a compute dispatch of the device times the largest size of a thread
    ///   group along its axis, or the three extents give more than 2^26 rays.
    /// - [`ErrorKind::UnsupportedParameter`] when the reflected layout of a
    ///   plain value does not hold the value.
    /// - [`ErrorKind::Backend`] when the backend reports an error while it
    ///   prepares or submits the work.
    pub fn dispatch(&self, size: [u32; 3]) -> Result<()> {
        let pipeline = self.pipeline;
        let (plan, index) = self.prepare(size)?;
        pipeline.inner.trace(
            pipeline.device.backend(),
            self.subject(),
            &pipeline.snapshot.bindings,
            &plan,
            self.given(),
            index,
            size,
        )
    }

    fn subject(&self) -> Subject<'_> {
        Subject::RayTracing(&self.ray_generation)
    }

    fn given(&self) -> Given<'_, 'a> {
        Given {
            arguments: &self.arguments,
            tables: &self.tables,
        }
    }

    /// Checks the dispatch of `size` rays and returns what it binds, with the
    /// position of its ray generation entry point in the pipeline.
    fn prepare(&self, size: [u32; 3]) -> Result<(Plan, usize)> {
        let snapshot = &self.pipeline.snapshot;
        let subject = self.subject();
        let index = ray_generation_index(&self.ray_generation, &snapshot.ray_generation)?;
        let tables = attached(&self.tables, &self.pipeline.device);
        let parameters = Parameters {
            subject,
            bindings: snapshot.bindings.as_slice(),
            immediates: None,
            heap: Heap {
                uses: snapshot.uses_heap,
                tables: &tables,
            },
        };
        let checked = check_arguments(parameters, &self.arguments)?;
        check_traced_geometry(subject, snapshot.flags, &self.arguments, parameters.heap)?;
        let plan = finish(parameters, &self.arguments, checked, &[])?;
        let device = self.pipeline.device.backend();
        check_rays(subject, size, self.pipeline.inner.max_ray_extents(device))?;
        Ok((plan, index))
    }
}

impl fmt::Debug for Trace<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let paths: Vec<&str> = self.arguments.iter().map(|(path, _)| &**path).collect();
        f.debug_struct("Trace")
            .field("ray_generation", &self.ray_generation)
            .field("arguments", &paths)
            .finish_non_exhaustive()
    }
}

/// Returns the position of the ray generation entry point `name` among the
/// ray generation entry points `names` of a pipeline, or fails with
/// [`ErrorKind::NotFound`] when the pipeline has none of that name.
fn ray_generation_index(name: &str, names: &[String]) -> Result<usize> {
    let subject = Subject::RayTracing(name);
    names.iter().position(|given| given == name).ok_or_else(|| {
        Error::new(ErrorKind::NotFound, subject.operation()).with_detail(format!(
            "the pipeline has no ray generation entry point named `{name}`"
        ))
    })
}

/// Fails with [`ErrorKind::InvalidArgument`] when an extent of `size` is
/// larger than the largest extent along its axis, `max_extents`, or the three
/// extents give more than [`MAX_RAYS`] rays.
pub(crate) fn check_rays(
    subject: Subject<'_>,
    size: [u32; 3],
    max_extents: [u64; 3],
) -> Result<()> {
    for ((axis, extent), max) in ["x", "y", "z"].into_iter().zip(size).zip(max_extents) {
        if u64::from(extent) > max {
            return Err(subject.invalid(format!(
                "the trace of {subject} dispatches {extent} rays along the {axis} axis, and the device allows {max}"
            )));
        }
    }
    let [x, y, z] = size.map(u64::from);
    let rays = x.checked_mul(y).and_then(|xy| xy.checked_mul(z));
    if rays.is_some_and(|rays| rays <= MAX_RAYS) {
        return Ok(());
    }
    Err(subject.invalid(format!(
        "the trace of {subject} dispatches {x} by {y} by {z} rays, more than the {MAX_RAYS} rays of one dispatch"
    )))
}

fn invalid(detail: String) -> Error {
    Error::new(ErrorKind::InvalidArgument, CREATE).with_detail(detail)
}

/// Returns the first name of `names` that appears twice, or `None`.
fn first_duplicate<'n>(names: impl IntoIterator<Item = &'n str>) -> Option<&'n str> {
    let mut seen = HashSet::new();
    names.into_iter().find(|name| !seen.insert(*name))
}

/// Checks the lists and the sizes of a builder, `lists`, which need no
/// record of an entry point, and returns the sizes with the recursion.
fn check_lists(lists: &Lists) -> Result<Limits> {
    if lists.ray_generation.is_empty() {
        return Err(invalid(
            "the builder has no ray generation entry point, so add one with `ray_generation`"
                .to_owned(),
        ));
    }
    for (list, setter) in [
        (&lists.ray_generation, "ray_generation"),
        (&lists.miss, "miss"),
        (&lists.callable, "callable"),
    ] {
        if let Some(name) = first_duplicate(list.iter().map(String::as_str)) {
            return Err(invalid(format!("`{setter}` names `{name}` twice")));
        }
    }
    if let Some(name) = first_duplicate(lists.hit_groups.iter().map(HitGroup::name)) {
        return Err(invalid(format!("two hit groups have the name `{name}`")));
    }
    for group in &lists.hit_groups {
        let name = group.name();
        if name.is_empty() {
            return Err(invalid("a hit group has an empty name".to_owned()));
        }
        if name.contains('\0') {
            return Err(invalid(format!(
                "the name of the hit group `{}` holds a NUL byte",
                name.escape_default()
            )));
        }
        if group.entry_points().next().is_none() {
            return Err(invalid(format!(
                "the hit group `{name}` names no entry point, so give it a closest-hit, any-hit, or intersection entry point"
            )));
        }
    }
    check_geometry_settings(lists)?;
    let Some(max_payload_size) = lists.max_payload_size else {
        return Err(invalid(
            "the builder states no payload size, so call `max_payload_size`".to_owned(),
        ));
    };
    let Some(max_attribute_size) = lists.max_attribute_size else {
        return Err(invalid(
            "the builder states no size of hit attributes, so call `max_attribute_size`".to_owned(),
        ));
    };
    if max_payload_size < 4 || max_payload_size % 4 != 0 {
        return Err(invalid(format!(
            "`max_payload_size` is {max_payload_size}, which is not a multiple of 4 of at least 4"
        )));
    }
    if !(4..=MAX_ATTRIBUTE_SIZE).contains(&max_attribute_size) || max_attribute_size % 4 != 0 {
        return Err(invalid(format!(
            "`max_attribute_size` is {max_attribute_size}, which is not a multiple of 4 from 4 to {MAX_ATTRIBUTE_SIZE}"
        )));
    }
    Ok(Limits {
        payload_size: max_payload_size,
        attribute_size: max_attribute_size,
        recursion: lists.max_recursion,
    })
}

/// Returns the record of each entry point that the lists of a builder,
/// `lists`, name, each once, in the order in which the lists and then the
/// hit groups first name them.
///
/// It fails with [`ErrorKind::NotFound`] on a name that is no entry point of
/// the module of the stage of its place, and with
/// [`ErrorKind::InvalidArgument`] on a hit group that
/// has the name of an entry point of the pipeline, because the pipeline
/// would then find the entry point where the shader table names the group.
/// It also fails on a name that the lists name in two stages, such as one
/// name of two overloaded functions of a miss and a closest-hit stage,
/// because slang-rhi, like the exports of Direct3D 12, finds an entry point
/// by its name alone.
fn select<'r>(
    records: &'r [CompiledRayTracing],
    lists: &Lists,
) -> Result<Vec<&'r CompiledRayTracing>> {
    let mut named: Vec<(&str, RayTracingStage)> = Vec::new();
    for (list, stage) in [
        (&lists.ray_generation, RayTracingStage::RayGeneration),
        (&lists.miss, RayTracingStage::Miss),
        (&lists.callable, RayTracingStage::Callable),
    ] {
        named.extend(list.iter().map(|name| (name.as_str(), stage)));
    }
    for group in &lists.hit_groups {
        named.extend(group.entry_points());
    }
    let mut selected: Vec<&CompiledRayTracing> = Vec::new();
    for (name, stage) in named {
        let record = records
            .iter()
            .find(|record| record.stage == stage && record.name == name)
            .ok_or_else(|| {
                Error::new(ErrorKind::NotFound, CREATE)
                    .with_detail(format!("the module has no {} named `{name}`", stage.noun()))
            })?;
        match selected.iter().find(|kept| kept.name == record.name) {
            Some(kept) if kept.stage != record.stage => {
                return Err(invalid(format!(
                    "the pipeline names `{name}` as a {} and as a {}, and a pipeline takes each name once, because Direct3D 12 and slang-rhi find an entry point by its name alone",
                    kept.stage.noun(),
                    stage.noun()
                )));
            }
            Some(_) => {}
            None => selected.push(record),
        }
    }
    for group in &lists.hit_groups {
        if selected.iter().any(|record| record.name == group.name()) {
            return Err(invalid(format!(
                "the hit group `{}` has the name of an entry point of the pipeline, so give it another name",
                group.name()
            )));
        }
    }
    Ok(selected)
}

/// Returns the layout of each record of `selected`, or fails with the
/// rejection of the first record that holds one.
fn usable<'r>(selected: &[&'r CompiledRayTracing]) -> Result<Vec<&'r RayTracingLayout>> {
    selected
        .iter()
        .map(|record| {
            record
                .usable
                .as_ref()
                .map_err(|rejection| rejection.error(CREATE))
        })
        .collect()
}

#[cfg(test)]
mod tests;
