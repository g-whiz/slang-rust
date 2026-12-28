mod built_in;
mod flags;

use std::cell::RefCell;
use std::ffi::{CString, c_char};
use std::marker::PhantomData;
use std::ops::Range;
use std::ptr::{self, NonNull};
use std::rc::Rc;

use slang_compiler::Stage;
use slang_rhi_sys::{IDevice, IRayTracingPassEncoder, IRayTracingPipeline, IShaderTable};

use crate::acceleration::Recording;
use crate::command::{CommandEncoder, run_then_end};
use crate::device::{Device, DeviceType, within_limit};
use crate::error::{self, Error, Operation, Result, check_device, check_feature};
use crate::guard;
use crate::owned::Owned;
use crate::parameters::Parameters;
use crate::program::{EntryPointRecord, ShaderProgram, diagnostics};
use crate::resource_table::{HeapUse, check_heap_use, prepare_pass};
use crate::shader_object::{self, Pass, ShaderObject};

use self::built_in::check_built_in_intersection;
use self::flags::check_flags;

pub use self::built_in::BuiltInIntersection;
pub use self::flags::RayTracingPipelineFlags;

/// The largest number of rays of one dispatch, the product of its three
/// extents.
///
/// Vulkan bounds the product by `maxRayDispatchInvocationCount`, which
/// slang-rhi does not report, and Direct3D 12 by 2^30. 2^26 is the smallest
/// value that a tested Vulkan adapter reports.
const MAX_RAYS: u64 = 1 << 26;

/// The largest size of the hit attributes of a pipeline, which Direct3D 12
/// allows and every Vulkan device supports.
const MAX_ATTRIBUTE_SIZE: u32 = 32;

/// The stages of the entry points that a ray tracing pipeline takes.
const RAY_TRACING_STAGES: [Stage; 6] = [
    Stage::RayGeneration,
    Stage::Intersection,
    Stage::AnyHit,
    Stage::ClosestHit,
    Stage::Miss,
    Stage::Callable,
];

/// A hit group of a ray tracing pipeline: the entry points that run when a
/// ray hits a geometry whose record in the shader table names the group.
///
/// A group has a name, which a [`ShaderTableDesc`] names it by, and at least
/// one of a closest-hit, an any-hit, and an intersection entry point, each
/// named as it appears in generated code. A group with an intersection entry
/// point serves geometries of boxes, one with a [`BuiltInIntersection`] serves
/// geometries of spheres or of linear swept spheres, and one with neither
/// serves triangles.
///
/// # Examples
///
/// See the example of [`Device::create_ray_tracing_pipeline`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HitGroupDesc<'a> {
    name: &'a str,
    closest_hit: Option<&'a str>,
    any_hit: Option<&'a str>,
    intersection: Option<&'a str>,
    built_in_intersection: Option<BuiltInIntersection>,
}

impl<'a> HitGroupDesc<'a> {
    /// Creates a hit group of the name `name` with no entry point.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_ray_tracing_pipeline`].
    #[must_use]
    pub fn new(name: &'a str) -> Self {
        Self {
            name,
            closest_hit: None,
            any_hit: None,
            intersection: None,
            built_in_intersection: None,
        }
    }

    /// Returns a copy whose closest-hit entry point is `entry_point`.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_ray_tracing_pipeline`].
    #[must_use]
    pub fn with_closest_hit(self, entry_point: &'a str) -> Self {
        Self {
            closest_hit: Some(entry_point),
            ..self
        }
    }

    /// Returns a copy whose any-hit entry point is `entry_point`.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_ray_tracing_pipeline`].
    #[must_use]
    pub fn with_any_hit(self, entry_point: &'a str) -> Self {
        Self {
            any_hit: Some(entry_point),
            ..self
        }
    }

    /// Returns a copy whose intersection entry point is `entry_point`.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_ray_tracing_pipeline`].
    #[must_use]
    pub fn with_intersection(self, entry_point: &'a str) -> Self {
        Self {
            intersection: Some(entry_point),
            ..self
        }
    }

    /// Returns a copy with the built-in intersection `intersection` for a
    /// geometry of spheres or of linear swept spheres.
    ///
    /// The group still names a closest-hit or an any-hit entry point, and no
    /// intersection entry point. The pipeline needs the flag that
    /// [`BuiltInIntersection`] names.
    ///
    /// The shader decides which hit group a ray reaches, so the crate cannot
    /// check that a ray reaches each sphere and each linear swept sphere
    /// through a group with the matching built-in intersection. A trace that
    /// reaches one through another group is not valid use of the graphics API.
    ///
    /// # Examples
    ///
    /// See the example of [`BuiltInIntersection`].
    #[must_use]
    pub fn with_built_in_intersection(self, intersection: BuiltInIntersection) -> Self {
        Self {
            built_in_intersection: Some(intersection),
            ..self
        }
    }
}

/// The largest sizes in bytes of the data that the entry points of a ray
/// tracing pipeline pass to each other, for [`RayTracingPipelineDesc::new`].
///
/// # Examples
///
/// This example states the sizes of a pipeline whose payload is one `float4`
/// and whose rays hit triangles only:
///
/// ```
/// use slang_rhi::RayTracingSizes;
///
/// let sizes = RayTracingSizes {
///     max_payload_size: 16,
///     max_attribute_size: 8,
/// };
/// # let _ = sizes;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_structs,
    reason = "a program builds the sizes with a struct literal, whose field names keep the two apart"
)]
pub struct RayTracingSizes {
    /// The size of the largest ray payload, at least 4 and a multiple of 4.
    ///
    /// On CUDA, a payload structure of 9 to 15 values of 32 bits needs padding
    /// to exactly 16 values, and one of 17 to 31 values needs padding to
    /// exactly 32. The program adds the padding as fields of the structure and
    /// states the padded size here, because Slang passes 16 or 32 values to
    /// OptiX for such a structure. With a smaller size here, the creation of
    /// the pipeline fails with the kind
    /// [`ErrorKind::Compile`](crate::ErrorKind::Compile). A structure without
    /// the padding is not detected, and a trace may then read and write other
    /// memory of the shader.
    pub max_payload_size: u32,
    /// The size of the largest hit attributes, from 4 to 32 and a multiple of
    /// 4. The attributes of a triangle, its two barycentrics, take 8 bytes.
    pub max_attribute_size: u32,
}

/// The description of a ray tracing pipeline: its hit groups, the largest
/// size of a ray payload and of hit attributes, the largest depth of
/// recursion of its rays, and the kinds of contents that it traces beyond
/// triangles and boxes.
///
/// Slang reports neither size, so the crate cannot check that the payload
/// and attribute structures of the entry points fit them. A payload or
/// attributes larger than the stated sizes are not valid use of the graphics
/// API, which the crate does not detect.
///
/// On Direct3D 12 from shader model 6.7, the DirectX Shader Compiler takes a
/// ray payload only from a structure with the attribute `[raypayload]` and
/// an access qualifier on each field, such as
/// `float4 colour : read(caller) : write(closesthit, miss);`, and fails the
/// creation of the pipeline otherwise.
///
/// # Examples
///
/// See the example of [`Device::create_ray_tracing_pipeline`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RayTracingPipelineDesc<'a> {
    hit_groups: &'a [HitGroupDesc<'a>],
    sizes: RayTracingSizes,
    max_recursion: u32,
    flags: RayTracingPipelineFlags,
}

impl<'a> RayTracingPipelineDesc<'a> {
    /// Creates the description of a pipeline with the hit groups
    /// `hit_groups`, in their order, whose ray payloads and hit attributes
    /// take at most the bytes of `sizes`, with the largest depth of recursion
    /// 1 and no flags.
    ///
    /// A size below the largest payload or attribute structure of the entry
    /// points is not valid use of the graphics API.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_ray_tracing_pipeline`].
    #[must_use]
    pub fn new(hit_groups: &'a [HitGroupDesc<'a>], sizes: RayTracingSizes) -> Self {
        Self {
            hit_groups,
            sizes,
            max_recursion: 1,
            flags: RayTracingPipelineFlags::empty(),
        }
    }

    /// Returns a copy whose rays recurse at most `max_recursion` levels
    /// deep, where 1 lets the ray generation entry point trace rays and the
    /// entry points of hit groups and miss entry points trace none.
    ///
    /// The crate passes the depth unchecked, because slang-rhi does not
    /// report the limit of the device. A depth above that limit is not valid
    /// use of the graphics API. Every Vulkan device allows at least 1, and
    /// Direct3D 12 allows 31.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_ray_tracing_pipeline`].
    #[must_use]
    pub fn with_max_recursion(self, max_recursion: u32) -> Self {
        Self {
            max_recursion,
            ..self
        }
    }

    /// Returns a copy with the flags `flags`, which replace the earlier ones.
    ///
    /// A trace of a structure of spheres, of linear swept spheres, or of
    /// triangles with opacity micromaps needs the flag of that kind, as
    /// [`RayTracingPipelineFlags`] describes.
    ///
    /// # Examples
    ///
    /// This example describes a pipeline that traces triangles with opacity
    /// micromaps:
    ///
    /// ```
    /// use slang_rhi::{
    ///     HitGroupDesc, RayTracingPipelineDesc, RayTracingPipelineFlags, RayTracingSizes,
    /// };
    ///
    /// let hit_groups = [HitGroupDesc::new("triangles").with_closest_hit("hit")];
    /// let sizes = RayTracingSizes {
    ///     max_payload_size: 16,
    ///     max_attribute_size: 8,
    /// };
    /// let desc = RayTracingPipelineDesc::new(&hit_groups, sizes)
    ///     .with_flags(RayTracingPipelineFlags::OPACITY_MICROMAPS);
    /// # let _ = desc;
    /// ```
    #[must_use]
    pub fn with_flags(self, flags: RayTracingPipelineFlags) -> Self {
        Self { flags, ..self }
    }
}

/// The description of a shader table: the entry points of its ray
/// generation, miss, and callable records, and the hit groups of its hit
/// group records, each in the order that a shader indexes them.
///
/// Name each entry point as it appears in generated code, and each hit group
/// by its name in the [`RayTracingPipelineDesc`] of the pipeline that the
/// table is bound with.
///
/// # Examples
///
/// See the example of [`Device::create_ray_tracing_pipeline`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ShaderTableDesc<'a> {
    ray_generation: &'a [&'a str],
    miss: &'a [&'a str],
    hit_groups: &'a [&'a str],
    callable: &'a [&'a str],
}

impl<'a> ShaderTableDesc<'a> {
    /// Creates the description of a table with the ray generation entry
    /// points `ray_generation` and no other record.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_ray_tracing_pipeline`].
    #[must_use]
    pub fn new(ray_generation: &'a [&'a str]) -> Self {
        Self {
            ray_generation,
            miss: &[],
            hit_groups: &[],
            callable: &[],
        }
    }

    /// Returns a copy with the miss entry points `miss`.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_ray_tracing_pipeline`].
    #[must_use]
    pub fn with_miss(self, miss: &'a [&'a str]) -> Self {
        Self { miss, ..self }
    }

    /// Returns a copy with the hit groups `hit_groups`.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_ray_tracing_pipeline`].
    #[must_use]
    pub fn with_hit_groups(self, hit_groups: &'a [&'a str]) -> Self {
        Self { hit_groups, ..self }
    }

    /// Returns a copy with the callable entry points `callable`.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_ray_tracing_pipeline`].
    #[must_use]
    pub fn with_callable(self, callable: &'a [&'a str]) -> Self {
        Self { callable, ..self }
    }
}

/// A ray tracing pipeline of a device, which holds the compiled code of the
/// ray tracing entry points of a shader program and its hit groups.
///
/// Create one with [`Device::create_ray_tracing_pipeline`], and bind it with a
/// [`ShaderTable`] of the same program in a ray tracing pass with
/// [`RayTracingPassEncoder::bind_pipeline`]. A pipeline holds its [`Device`]
/// and its [`ShaderProgram`], so both live at least as long as the pipeline.
///
/// [`Clone`] returns another handle to the same pipeline, which adds a
/// reference to it in slang-rhi.
///
/// A pipeline is neither [`Send`] nor [`Sync`], because slang-rhi documents
/// no rule for the use of its objects from several threads.
///
/// # Examples
///
/// See the example of [`Device::create_ray_tracing_pipeline`].
///
/// A pipeline cannot move to another thread, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::RayTracingPipeline>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::RayTracingPipeline>();
/// ```
#[derive(Clone, Debug)]
pub struct RayTracingPipeline {
    raw: Owned<IRayTracingPipeline>,
    device: Device,
    program: ShaderProgram,
    /// The names of the hit groups of the pipeline, which a bind checks the
    /// hit groups of its shader table against.
    hit_groups: Vec<String>,
    /// The flags of the pipeline, which a bind records with the structures
    /// that it binds.
    flags: RayTracingPipelineFlags,
    /// The parameters that a bind has to set.
    parameters: Rc<Parameters>,
}

/// A shader table of a device, the records through which a ray tracing pass
/// finds the entry points and hit groups that each ray runs.
///
/// Create one with [`Device::create_shader_table`], and bind it with a
/// [`RayTracingPipeline`] of the same program. A table holds its [`Device`]
/// and its [`ShaderProgram`], so both live at least as long as the table.
/// The records of a table take no parameters of their own.
///
/// [`Clone`] returns another handle to the same table, which adds a
/// reference to it in slang-rhi.
///
/// A table is neither [`Send`] nor [`Sync`], because slang-rhi documents no
/// rule for the use of its objects from several threads.
///
/// # Examples
///
/// See the example of [`Device::create_ray_tracing_pipeline`].
///
/// A table cannot move to another thread, so this example does not compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::ShaderTable>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::ShaderTable>();
/// ```
#[derive(Clone, Debug)]
pub struct ShaderTable {
    raw: Owned<IShaderTable>,
    device: Device,
    program: ShaderProgram,
    ray_generation_count: u32,
    /// The names of the hit groups of the table, which a bind checks against
    /// the hit groups of the pipeline.
    hit_groups: Vec<String>,
}

/// A ray tracing pass of a command encoder, in which ray tracing pipelines
/// are bound with their shader tables and rays are dispatched.
///
/// A pass exists only inside the closure of
/// [`CommandEncoder::ray_tracing_pass`], which begins it before the closure
/// runs and ends it after the closure returns, so no pass outlives its
/// closure.
///
/// A pass is neither [`Send`] nor [`Sync`], because slang-rhi documents no
/// rule for the use of its objects from several threads.
///
/// # Examples
///
/// See the example of [`Device::create_ray_tracing_pipeline`].
///
/// A pass cannot leave its closure, so this example, which tries to keep the
/// pass after the closure, does not compile:
///
/// ```compile_fail,E0521
/// use slang_rhi::CommandEncoder;
///
/// fn escape(encoder: &mut CommandEncoder) -> slang_rhi::Result<()> {
///     let mut kept = None;
///     encoder.ray_tracing_pass(|pass| {
///         kept = Some(pass);
///         slang_rhi::Result::Ok(())
///     })?;
///     drop(kept);
///     Ok(())
/// }
/// ```
///
/// The root shader object cannot leave the closure of
/// [`RayTracingPassEncoder::bind_pipeline`] either, so this example does not
/// compile:
///
/// ```compile_fail,E0521
/// use slang_rhi::{RayTracingPassEncoder, RayTracingPipeline, ShaderTable};
///
/// fn escape(
///     pass: &mut RayTracingPassEncoder<'_>,
///     pipeline: &RayTracingPipeline,
///     table: &ShaderTable,
/// ) -> slang_rhi::Result<()> {
///     let mut kept = None;
///     pass.bind_pipeline(pipeline, table, |root| {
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
/// assert_send::<slang_rhi::RayTracingPassEncoder<'static>>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::RayTracingPassEncoder<'static>>();
/// ```
#[derive(Debug)]
pub struct RayTracingPassEncoder<'e> {
    raw: NonNull<IRayTracingPassEncoder>,
    device: NonNull<IDevice>,
    max_extents: [u64; 3],
    recording: &'e RefCell<Recording>,
    /// What the last bind bound, or `None` while no bind has succeeded since
    /// the last one began.
    bound: Option<Bound>,
    encoder: PhantomData<&'e mut ()>,
}

/// What the dispatches of a pass read of the bind before them.
#[derive(Debug)]
struct Bound {
    /// The count of the ray generation records of the shader table.
    ray_generation_count: u32,
    /// The places in the recording of the acceleration structures that the
    /// shader objects of the pipeline bound, nested ones included. The objects
    /// exist only during the bind, so no later binding is one of theirs.
    structures: Range<usize>,
    flags: RayTracingPipelineFlags,
    heap: HeapUse,
}

/// The C strings of a hit group, which the descriptor of slang-rhi points
/// into.
#[derive(Debug)]
struct HitGroupNames {
    name: CString,
    closest_hit: Option<CString>,
    any_hit: Option<CString>,
    intersection: Option<CString>,
}

impl HitGroupNames {
    fn to_raw(&self) -> slang_rhi_sys::HitGroupDesc {
        let pointer =
            |name: &Option<CString>| name.as_ref().map_or(ptr::null(), |name| name.as_ptr());
        slang_rhi_sys::HitGroupDesc {
            hitGroupName: self.name.as_ptr(),
            closestHitEntryPoint: pointer(&self.closest_hit),
            anyHitEntryPoint: pointer(&self.any_hit),
            intersectionEntryPoint: pointer(&self.intersection),
        }
    }
}

/// The C strings of the four lists of a shader table.
#[derive(Debug)]
struct TableNames {
    ray_generation: Vec<CString>,
    miss: Vec<CString>,
    hit_groups: Vec<CString>,
    callable: Vec<CString>,
}

/// Converts `name`, a name of what `what` describes, to a C string, and
/// refuses an empty name and one with a NUL byte.
fn c_name(name: &str, what: &str, operation: Operation) -> Result<CString> {
    if name.is_empty() {
        return Err(Error::invalid(
            operation,
            format!("{what} has an empty name"),
        ));
    }
    CString::new(name).map_err(|_nul| {
        Error::invalid(
            operation,
            format!("{what} has the name {name:?}, which holds a NUL byte"),
        )
    })
}

/// Checks that `name` names an entry point of the stage `stage` among
/// `entry_points`, where `what` describes the place that names it.
fn check_entry_point(
    entry_points: &[EntryPointRecord],
    name: &str,
    stage: Stage,
    what: &str,
    operation: Operation,
) -> Result<()> {
    let mut stages = entry_points
        .iter()
        .filter(|entry_point| entry_point.name == name)
        .map(|entry_point| entry_point.stage)
        .peekable();
    if stages.peek().is_none() {
        return Err(Error::invalid(
            operation,
            format!("{what} names {name:?}, which is not an entry point of the shader program"),
        ));
    }
    let found: Vec<Option<Stage>> = stages.collect();
    if found.contains(&Some(stage)) {
        Ok(())
    } else {
        Err(Error::invalid(
            operation,
            format!(
                "{what} names the entry point {name:?}, whose stage is {found:?} and not {stage:?}"
            ),
        ))
    }
}

/// Checks that `entry_points` has at least one entry point of the ray
/// generation stage, and only entry points of ray tracing stages.
fn check_program_stages(entry_points: &[EntryPointRecord]) -> Result<()> {
    let operation = Operation::CreateRayTracingPipeline;
    for entry_point in entry_points {
        if !entry_point
            .stage
            .is_some_and(|stage| RAY_TRACING_STAGES.contains(&stage))
        {
            return Err(Error::invalid(
                operation,
                format!(
                    "the entry point {:?} of the shader program has the stage {:?}, which a ray tracing pipeline does not take",
                    entry_point.name, entry_point.stage
                ),
            ));
        }
    }
    if entry_points
        .iter()
        .any(|entry_point| entry_point.stage == Some(Stage::RayGeneration))
    {
        Ok(())
    } else {
        Err(Error::invalid(
            operation,
            "the shader program has no entry point of the stage RayGeneration",
        ))
    }
}

/// Checks the sizes of a ray payload and of hit attributes.
fn check_payload_sizes(max_payload_size: u32, max_attribute_size: u32) -> Result<()> {
    let operation = Operation::CreateRayTracingPipeline;
    if max_payload_size < 4 || !max_payload_size.is_multiple_of(4) {
        return Err(Error::invalid(
            operation,
            format!(
                "the largest payload size {max_payload_size} is not a multiple of 4 of at least 4"
            ),
        ));
    }
    if !(4..=MAX_ATTRIBUTE_SIZE).contains(&max_attribute_size)
        || !max_attribute_size.is_multiple_of(4)
    {
        return Err(Error::invalid(
            operation,
            format!(
                "the largest attribute size {max_attribute_size} is not a multiple of 4 from 4 to {MAX_ATTRIBUTE_SIZE}"
            ),
        ));
    }
    Ok(())
}

/// Checks the hit groups `hit_groups` against the entry points
/// `entry_points` of the program and the flags `flags` of the pipeline, and
/// returns their C strings for a device of the type `device_type`.
///
/// A hit group may not take the name of an entry point, because slang-rhi
/// keeps the names of the general entry points and of the hit groups in one
/// map on Vulkan, where the entry point would shadow the group, and
/// Direct3D 12 requires distinct names for the exports of a pipeline.
fn check_hit_groups(
    hit_groups: &[HitGroupDesc<'_>],
    entry_points: &[EntryPointRecord],
    flags: RayTracingPipelineFlags,
    device_type: DeviceType,
) -> Result<Vec<HitGroupNames>> {
    let operation = Operation::CreateRayTracingPipeline;
    let mut names = Vec::with_capacity(hit_groups.len());
    for (index, group) in hit_groups.iter().enumerate() {
        let what = format!("the hit group {index}");
        let name = c_name(group.name, &what, operation)?;
        if hit_groups[..index]
            .iter()
            .any(|earlier| earlier.name == group.name)
        {
            return Err(Error::invalid(
                operation,
                format!(
                    "{what} has the name {:?} of an earlier hit group",
                    group.name
                ),
            ));
        }
        if entry_points
            .iter()
            .any(|entry_point| entry_point.name == group.name)
        {
            return Err(Error::invalid(
                operation,
                format!(
                    "{what} has the name {:?} of an entry point of the shader program",
                    group.name
                ),
            ));
        }
        if group.closest_hit.is_none() && group.any_hit.is_none() && group.intersection.is_none() {
            return Err(Error::invalid(
                operation,
                format!("{what} names no closest-hit, any-hit, or intersection entry point"),
            ));
        }
        let entry = |entry_point: Option<&str>, stage: Stage, place: &str| {
            entry_point
                .map(|entry_point| {
                    let place = format!("the {place} entry point of {what}");
                    let converted = c_name(entry_point, &place, operation)?;
                    check_entry_point(entry_points, entry_point, stage, &place, operation)?;
                    Ok(converted)
                })
                .transpose()
        };
        let closest_hit = entry(group.closest_hit, Stage::ClosestHit, "closest-hit")?;
        let any_hit = entry(group.any_hit, Stage::AnyHit, "any-hit")?;
        let mut intersection = entry(group.intersection, Stage::Intersection, "intersection")?;
        if let Some(built_in) = group.built_in_intersection {
            check_built_in_intersection(group.name, built_in, group.intersection, flags)?;
            intersection = built_in.name_on(device_type).map(CString::from);
        }
        names.push(HitGroupNames {
            name,
            closest_hit,
            any_hit,
            intersection,
        });
    }
    Ok(names)
}

/// Checks the description `desc` of a shader table against the entry points
/// `entry_points` of its program, and returns its C strings.
fn check_table(
    desc: &ShaderTableDesc<'_>,
    entry_points: &[EntryPointRecord],
) -> Result<TableNames> {
    let operation = Operation::CreateShaderTable;
    if desc.ray_generation.is_empty() {
        return Err(Error::invalid(
            operation,
            "the shader table has no ray generation entry point",
        ));
    }
    let entries = |names: &[&str], stage: Stage, list: &str| -> Result<Vec<CString>> {
        names
            .iter()
            .enumerate()
            .map(|(index, name)| {
                let what = format!("the {list} record {index}");
                let converted = c_name(name, &what, operation)?;
                check_entry_point(entry_points, name, stage, &what, operation)?;
                Ok(converted)
            })
            .collect()
    };
    let ray_generation = entries(desc.ray_generation, Stage::RayGeneration, "ray generation")?;
    let miss = entries(desc.miss, Stage::Miss, "miss")?;
    let callable = entries(desc.callable, Stage::Callable, "callable")?;
    let hit_groups = desc
        .hit_groups
        .iter()
        .enumerate()
        .map(|(index, name)| c_name(name, &format!("the hit group record {index}"), operation))
        .collect::<Result<_>>()?;
    Ok(TableNames {
        ray_generation,
        miss,
        hit_groups,
        callable,
    })
}

/// Checks that a table whose program is that of the pipeline, which
/// `same_program` says, names only hit groups of the pipeline.
fn check_table_binding(
    same_program: bool,
    table_hit_groups: &[String],
    pipeline_hit_groups: &[String],
) -> Result<()> {
    let operation = Operation::BindRayTracingPipeline;
    if !same_program {
        return Err(Error::invalid(
            operation,
            "the shader table was created from another shader program than the pipeline",
        ));
    }
    match table_hit_groups
        .iter()
        .find(|name| !pipeline_hit_groups.contains(name))
    {
        Some(name) => Err(Error::invalid(
            operation,
            format!(
                "the shader table names the hit group {name:?}, which the pipeline does not have"
            ),
        )),
        None => Ok(()),
    }
}

/// Checks a dispatch of rays of the ray generation record `ray_generation`
/// of a table of `ray_generation_count` records, with the extents `size`
/// against the largest extent along each axis, `max_extents`, of which 0 is
/// an extent that the device does not report.
fn check_rays(
    ray_generation: u32,
    ray_generation_count: u32,
    size: [u32; 3],
    max_extents: [u64; 3],
) -> Result<()> {
    let operation = Operation::DispatchRays;
    if ray_generation >= ray_generation_count {
        return Err(Error::invalid(
            operation,
            format!(
                "the ray generation record {ray_generation} is past the {ray_generation_count} records of the shader table"
            ),
        ));
    }
    for ((axis, extent), max) in ["x", "y", "z"].into_iter().zip(size).zip(max_extents) {
        if !within_limit(u64::from(extent), max) {
            return Err(Error::invalid(
                operation,
                format!("{extent} rays along {axis} exceed the limit {max} of the device"),
            ));
        }
    }
    let [x, y, z] = size.map(u64::from);
    let rays = x.checked_mul(y).and_then(|xy| xy.checked_mul(z));
    if rays.is_some_and(|rays| rays <= MAX_RAYS) {
        Ok(())
    } else {
        Err(Error::invalid(
            operation,
            format!("{x} by {y} by {z} rays exceed the {MAX_RAYS} rays of one dispatch"),
        ))
    }
}

/// Returns a pointer to each of `names`.
fn name_pointers(names: &[CString]) -> Vec<*const c_char> {
    names.iter().map(|name| name.as_ptr()).collect()
}

/// Returns the pointer to the first element of `pointers`, or null when it
/// is empty, so that slang-rhi reads no pointer of an empty list.
fn list_pointer(pointers: &[*const c_char]) -> *const *const c_char {
    if pointers.is_empty() {
        ptr::null()
    } else {
        pointers.as_ptr()
    }
}

/// Returns the length of a list as the count of a descriptor of slang-rhi.
fn count(length: usize, what: &str, operation: Operation) -> Result<u32> {
    u32::try_from(length).map_err(|_overflow| Error::invalid(operation, format!("too many {what}")))
}

impl Device {
    /// Creates a ray tracing pipeline from the ray tracing entry points of
    /// `program` and the hit groups of `desc`.
    ///
    /// The program has at least one ray generation entry point, and only
    /// entry points of the ray generation, intersection, any-hit,
    /// closest-hit, miss, and callable stages. Each entry point that a hit
    /// group names is an entry point of the program of the stage of its
    /// place, named as it appears in generated code.
    ///
    /// On a Vulkan device, a program whose shader multiplies cooperative
    /// vectors with a combination of component types that
    /// [`Device::cooperative_vector_properties`] does not list is not valid
    /// use of Vulkan. This method does not check it, and the driver can end
    /// the process.
    ///
    /// # Examples
    ///
    /// This example creates the pipeline and the shader table of a program
    /// whose ray generation entry point `rayGen` traces rays against the
    /// top-level structure `scene`, with the miss entry point `miss` and the
    /// hit group `triangles` of the closest-hit entry point `hit`, and
    /// dispatches 64 by 64 rays. It needs a GPU driver with ray tracing at
    /// run time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slang_rhi::{
    ///     AccelerationStructure, Device, HitGroupDesc, RayTracingPipelineDesc, RayTracingSizes,
    ///     ShaderProgram, ShaderTableDesc,
    /// };
    ///
    /// fn trace(
    ///     device: &Device,
    ///     program: &ShaderProgram,
    ///     scene: &AccelerationStructure,
    /// ) -> slang_rhi::Result<()> {
    ///     let hit_groups = [HitGroupDesc::new("triangles").with_closest_hit("hit")];
    ///     let sizes = RayTracingSizes {
    ///         max_payload_size: 16,
    ///         max_attribute_size: 8,
    ///     };
    ///     let desc = RayTracingPipelineDesc::new(&hit_groups, sizes);
    ///     let pipeline = device.create_ray_tracing_pipeline(program, &desc)?;
    ///     let table = device.create_shader_table(
    ///         program,
    ///         &ShaderTableDesc::new(&["rayGen"])
    ///             .with_miss(&["miss"])
    ///             .with_hit_groups(&["triangles"]),
    ///     )?;
    ///     let queue = device.queue()?;
    ///     let mut encoder = queue.create_command_encoder()?;
    ///     encoder.ray_tracing_pass(|pass| {
    ///         pass.bind_pipeline(&pipeline, &table, |root| {
    ///             root.set_acceleration_structure(root.offset_of("scene")?, scene)
    ///         })?;
    ///         pass.dispatch_rays(0, [64, 64, 1])
    ///     })?;
    ///     queue.submit([encoder.finish()?])?;
    ///     queue.wait_on_host()
    /// }
    /// # let _ = trace;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, when the device offers no ray tracing pipelines or
    /// lacks the feature that a flag of `desc` needs. Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when one of these does not hold:
    ///
    /// - The program belongs to the device, has a ray generation entry point,
    ///   and has only entry points of ray tracing stages.
    /// - Each hit group has a name that is not empty, holds no NUL byte, and
    ///   differs from the name of every other hit group and of every entry
    ///   point of the program.
    /// - Each hit group names at least one entry point, and each entry point
    ///   that it names is an entry point of the program of the stage of its
    ///   place.
    /// - The largest payload size is a multiple of 4 of at least 4, and the
    ///   largest attribute size a multiple of 4 from 4 to 32.
    /// - The flags of `desc` hold only defined flags.
    /// - A hit group with a built-in intersection names no intersection entry
    ///   point, and `desc` has the flag that the built-in intersection needs.
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Compile`](crate::ErrorKind::Compile), with the messages of
    /// Slang as its diagnostics, when slang-rhi cannot compile the program or
    /// create the pipeline.
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) when the code
    /// reaches a resource through a `DescriptorHandle` and
    /// [`DeviceInfo::bindless`](crate::DeviceInfo::bindless) is false, or when
    /// the device is of the type CUDA and a parameter holds, or leads to memory
    /// that holds, a type that [CUDA and CPU devices](crate#cuda-and-cpu-devices)
    /// lists for that place.
    pub fn create_ray_tracing_pipeline(
        &self,
        program: &ShaderProgram,
        desc: &RayTracingPipelineDesc<'_>,
    ) -> Result<RayTracingPipeline> {
        let operation = Operation::CreateRayTracingPipeline;
        check_feature(self.info().ray_tracing(), "RayTracing", operation)?;
        check_flags(desc.flags, RayTracingPipelineFlags::offered_by(self.info()))?;
        check_device(
            program.device_ptr(),
            self.as_non_null(),
            "the shader program",
            operation,
        )?;
        let entry_points = program.entry_point_records();
        check_program_stages(entry_points)?;
        check_payload_sizes(desc.sizes.max_payload_size, desc.sizes.max_attribute_size)?;
        let names = check_hit_groups(
            desc.hit_groups,
            entry_points,
            desc.flags,
            self.info().device_type(),
        )?;
        program.check_stored_resources(operation)?;
        program.check_heap(operation)?;
        let raw_groups: Vec<slang_rhi_sys::HitGroupDesc> =
            names.iter().map(HitGroupNames::to_raw).collect();
        let raw_desc = slang_rhi_sys::RayTracingPipelineDesc {
            program: program.as_ptr(),
            hitGroupCount: count(raw_groups.len(), "hit groups", operation)?,
            hitGroups: if raw_groups.is_empty() {
                ptr::null()
            } else {
                raw_groups.as_ptr()
            },
            maxRecursion: desc.max_recursion,
            maxRayPayloadSize: desc.sizes.max_payload_size,
            maxAttributeSizeInBytes: desc.sizes.max_attribute_size,
            flags: desc.flags.to_raw(),
            ..slang_rhi_sys::RayTracingPipelineDesc::default()
        };
        let device = self.as_ptr();
        let mut out: *mut IRayTracingPipeline = ptr::null_mut();
        let (result, messages) =
            guard::call_collecting("IDevice::createRayTracingPipeline", || {
                // SAFETY: `device` is live while `self` lives, `raw_desc` is a
                // live descriptor whose program is a live program of this device
                // with a ray generation entry point, and whose hit groups live in
                // `raw_groups` and point into the C strings of `names`, which both
                // live through the call, and `out` is a live out-pointer.
                // slang-rhi keeps a reference to the program and copies the
                // strings.
                unsafe {
                    IDevice::createRayTracingPipeline(device, &raw const raw_desc, &raw mut out)
                }
            });
        error::check(operation, result, Some(diagnostics(&messages)))?;
        // SAFETY: the call succeeded, and slang-rhi returns the pipeline with
        // one reference added for the caller.
        let raw = unsafe { Owned::adopt(out) }.ok_or_else(|| Error::null(operation))?;
        Ok(RayTracingPipeline {
            raw,
            device: self.clone(),
            program: program.clone(),
            hit_groups: desc
                .hit_groups
                .iter()
                .map(|group| group.name.to_owned())
                .collect(),
            flags: desc.flags,
            parameters: program.required_parameters(operation)?,
        })
    }

    /// Creates a shader table of the entry points of `program` and the hit
    /// groups that `desc` names.
    ///
    /// The table has at least one ray generation record. Each ray
    /// generation, miss, and callable record names an entry point of the
    /// program of its stage, as it appears in generated code. The hit groups
    /// are checked when the table is bound with a pipeline.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_ray_tracing_pipeline`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, when the device offers no ray tracing pipelines.
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the program belongs to another
    /// device, when the table has no ray generation record, when a name is
    /// empty or holds a NUL byte, or when a ray generation, miss, or callable
    /// record does not name an entry point of the program of its stage.
    /// Returns the error that slang-rhi reports for the creation.
    pub fn create_shader_table(
        &self,
        program: &ShaderProgram,
        desc: &ShaderTableDesc<'_>,
    ) -> Result<ShaderTable> {
        let operation = Operation::CreateShaderTable;
        check_feature(self.info().ray_tracing(), "RayTracing", operation)?;
        check_device(
            program.device_ptr(),
            self.as_non_null(),
            "the shader program",
            operation,
        )?;
        let names = check_table(desc, program.entry_point_records())?;
        let ray_generation = name_pointers(&names.ray_generation);
        let miss = name_pointers(&names.miss);
        let hit_groups = name_pointers(&names.hit_groups);
        let callable = name_pointers(&names.callable);
        let ray_generation_count =
            count(ray_generation.len(), "ray generation records", operation)?;
        let raw_desc = slang_rhi_sys::ShaderTableDesc {
            rayGenShaderCount: ray_generation_count,
            rayGenShaderEntryPointNames: list_pointer(&ray_generation),
            missShaderCount: count(miss.len(), "miss records", operation)?,
            missShaderEntryPointNames: list_pointer(&miss),
            hitGroupCount: count(hit_groups.len(), "hit group records", operation)?,
            hitGroupNames: list_pointer(&hit_groups),
            callableShaderCount: count(callable.len(), "callable records", operation)?,
            callableShaderEntryPointNames: list_pointer(&callable),
            program: program.as_ptr(),
            ..slang_rhi_sys::ShaderTableDesc::default()
        };
        let device = self.as_ptr();
        let mut out: *mut IShaderTable = ptr::null_mut();
        let result = guard::call("IDevice::createShaderTable", || {
            // SAFETY: `device` is live while `self` lives, `raw_desc` is a
            // live descriptor whose program is a live program of this device,
            // whose four lists hold their counts of pointers to the C strings
            // of `names` or are null when empty, which all live through the
            // call, and which has no overwrite of a record, and `out` is a
            // live out-pointer. slang-rhi copies the names.
            unsafe { IDevice::createShaderTable(device, &raw const raw_desc, &raw mut out) }
        });
        error::check(operation, result, None)?;
        // SAFETY: the call succeeded, and slang-rhi returns the table with one
        // reference added for the caller.
        let raw = unsafe { Owned::adopt(out) }.ok_or_else(|| Error::null(operation))?;
        Ok(ShaderTable {
            raw,
            device: self.clone(),
            program: program.clone(),
            ray_generation_count,
            hit_groups: desc
                .hit_groups
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
        })
    }

    /// Returns the largest extent of a dispatch of rays along each axis of
    /// the device.
    fn max_ray_extents(&self) -> [u64; 3] {
        let (sizes, _threads) = self.thread_group_limits();
        ray_extents(self.max_thread_groups(), sizes)
    }
}

/// Returns the largest extent of a dispatch of rays along each axis: the
/// largest number of thread groups of a compute dispatch, `groups`, times the
/// largest size of a thread group, `sizes`, along the same axis. Along an
/// axis where the device reports either limit as 0, the product is 0, which
/// is an extent that the device does not report.
fn ray_extents(groups: [u32; 3], sizes: [u32; 3]) -> [u64; 3] {
    let mut extents = [0; 3];
    for ((extent, group), size) in extents.iter_mut().zip(groups).zip(sizes) {
        *extent = u64::from(group) * u64::from(size);
    }
    extents
}

impl CommandEncoder {
    /// Records a ray tracing pass, in which `f` binds ray tracing pipelines
    /// with their shader tables, sets their parameters, and dispatches rays,
    /// and returns the value of `f`.
    ///
    /// The method begins the pass, runs `f`, and ends the pass, whether `f`
    /// returns a value or an error or panics. A panic of `f` continues after
    /// the pass has ended.
    ///
    /// `f` returns an error of any type that an [`Error`] of this crate
    /// converts into, as the section
    /// [Errors in the closure of a pass](crate#errors-in-the-closure-of-a-pass)
    /// states.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_ray_tracing_pipeline`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, when the device offers no ray tracing pipelines,
    /// the error that `f` returns, and an error of kind
    /// [`ErrorKind::Failed`](crate::ErrorKind::Failed) when slang-rhi begins
    /// no pass.
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// an attached resource table does not fit the pass, as
    /// [`CommandEncoder::attach_resource_table`] states.
    pub fn ray_tracing_pass<R, E: From<Error>>(
        &mut self,
        f: impl FnOnce(&mut RayTracingPassEncoder<'_>) -> std::result::Result<R, E>,
    ) -> std::result::Result<R, E> {
        let device = self.device();
        check_feature(
            device.info().ray_tracing(),
            "RayTracing",
            Operation::BeginRayTracingPass,
        )?;
        let device_ptr = device.as_non_null();
        let max_extents = device.max_ray_extents();
        // SAFETY: the encoder is live while `self` lives, it is not finished,
        // because `finish` consumes it, no pass of it is open, because every
        // pass ends before its method returns or unwinds, and
        // `attach_resource_table` takes only tables of its device.
        unsafe {
            prepare_pass(
                self.as_non_null(),
                self.recording(),
                &[],
                Operation::BeginRayTracingPass,
            )
        }?;
        let encoder = self.as_ptr();
        let pass = guard::call("ICommandEncoder::beginRayTracingPass", || {
            // SAFETY: `encoder` is live while `self` lives, and no other pass
            // of it is open, because every pass ends before the method that
            // began it returns or unwinds.
            unsafe { slang_rhi_sys::ICommandEncoder::beginRayTracingPass(encoder) }
        });
        let pass = NonNull::new(pass).ok_or_else(|| Error::null(Operation::BeginRayTracingPass))?;
        // SAFETY: the pass belongs to the encoder, which `self` keeps alive,
        // and the mutable borrow of `self` keeps every other use of the
        // encoder out until the pass ends inside `run_ray_tracing_pass`.
        unsafe { run_ray_tracing_pass(pass, device_ptr, max_extents, self.recording(), f) }
    }
}

/// Runs `f` with the ray tracing pass `raw`, and ends the pass after `f`
/// returns or panics.
///
/// # Safety
///
/// `raw` points to the live pass encoder of a ray tracing pass that has
/// begun and not ended, whose command encoder stays alive and is not used in
/// any other way until this function returns. `device` is the device of the
/// encoder, `max_extents` the largest extent of a dispatch of rays along each
/// axis that it allows, and `recording` the recording of the encoder.
/// Breaking any of these is undefined behaviour.
unsafe fn run_ray_tracing_pass<R, E>(
    raw: NonNull<IRayTracingPassEncoder>,
    device: NonNull<IDevice>,
    max_extents: [u64; 3],
    recording: &RefCell<Recording>,
    f: impl FnOnce(&mut RayTracingPassEncoder<'_>) -> std::result::Result<R, E>,
) -> std::result::Result<R, E> {
    let pass = RayTracingPassEncoder {
        raw,
        device,
        max_extents,
        recording,
        bound: None,
        encoder: PhantomData,
    };
    let pass_encoder = raw.as_ptr();
    run_then_end(pass, f, || {
        guard::call("IRayTracingPassEncoder::end", || {
            // SAFETY: the caller guarantees that the pass is live and open,
            // and `f` has returned, so nothing borrows the pass any longer.
            unsafe { IRayTracingPassEncoder::end(pass_encoder) }
        });
    })
}

impl RayTracingPassEncoder<'_> {
    /// Binds `pipeline` with the shader table `table` for the dispatches that
    /// follow, runs `f`, which sets the parameters of the program on its root
    /// shader object, and returns the value of `f`.
    ///
    /// The table was created from the program of the pipeline, and each hit
    /// group that it names is a hit group of the pipeline.
    ///
    /// The root shader object holds the global parameters of the program and
    /// exists only inside `f`. `f` returns an error of any type that an
    /// [`Error`] of this crate converts into, as the section
    /// [Errors in the closure of a pass](crate#errors-in-the-closure-of-a-pass)
    /// states.
    ///
    /// The pipeline is bound once `f` returns a value. When the bind fails,
    /// or `f` returns an error or panics, no pipeline is bound, not even an
    /// earlier one, and the pass refuses to dispatch rays until a later bind
    /// succeeds, so no dispatch runs with parameters that `f` did not finish
    /// setting.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_ray_tracing_pipeline`].
    ///
    /// # Errors
    ///
    /// Returns the error that `f` returns. Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the pipeline or the table belongs
    /// to another device, when the table was created from another program
    /// than the pipeline, or when the table names a hit group that the
    /// pipeline does not have, and an error of kind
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
        pipeline: &RayTracingPipeline,
        table: &ShaderTable,
        f: impl FnOnce(&mut ShaderObject<'_>) -> std::result::Result<R, E>,
    ) -> std::result::Result<R, E> {
        self.bound = None;
        let operation = Operation::BindRayTracingPipeline;
        check_device(
            pipeline.device.as_non_null(),
            self.device,
            "the pipeline",
            operation,
        )?;
        check_device(
            table.device.as_non_null(),
            self.device,
            "the shader table",
            operation,
        )?;
        check_table_binding(
            table.program.as_ptr() == pipeline.program.as_ptr(),
            &table.hit_groups,
            &pipeline.hit_groups,
        )?;
        self.bind(
            (pipeline.raw.as_ptr(), pipeline.flags, &pipeline.parameters),
            table.raw.as_ptr(),
            table.ray_generation_count,
            f,
        )
    }

    /// Binds the pipeline `pipeline` of the flags `flags` with the table
    /// `table` of `ray_generation_count` ray generation records, both of the
    /// device of the pass, which the caller keeps alive through the call, runs
    /// `f` with its root object, and marks the pass as bound only when `f`
    /// returns a value.
    fn bind<R, E: From<Error>>(
        &mut self,
        (pipeline, flags, parameters): (
            *mut IRayTracingPipeline,
            RayTracingPipelineFlags,
            &Parameters,
        ),
        table: *mut IShaderTable,
        ray_generation_count: u32,
        f: impl FnOnce(&mut ShaderObject<'_>) -> std::result::Result<R, E>,
    ) -> std::result::Result<R, E> {
        self.bound = None;
        let first = self.recording.borrow().bindings();
        let pass = self.raw.as_ptr();
        let root = guard::call("IRayTracingPassEncoder::bindPipeline", || {
            // SAFETY: the pass is live and open while `self` lives, and
            // `pipeline` and `table` are a live pipeline and a live table of
            // the same device and program. slang-rhi keeps its own
            // references to both.
            unsafe { IRayTracingPassEncoder::bindPipeline(pass, pipeline, table) }
        });
        // SAFETY: the pass holds the root object until its next
        // `bindPipeline` or until the encoder is freed. `self` stays borrowed
        // mutably until this method returns, so neither happens before the
        // call returns.
        let value = unsafe {
            shader_object::set_parameters(
                root,
                self.device,
                Pass::RayTracing {
                    recording: self.recording,
                    flags,
                },
                parameters,
                Operation::BindRayTracingPipeline,
                f,
            )
        }?;
        self.bound = Some(Bound {
            ray_generation_count,
            structures: first..self.recording.borrow().bindings(),
            flags,
            heap: parameters.heap(),
        });
        Ok(value)
    }

    /// Dispatches `size` rays along the x, y, and z axes from the ray
    /// generation record at the index `ray_generation` of the table of the
    /// bound pipeline.
    ///
    /// The ray generation entry point runs once for each ray. An extent of 0
    /// along any axis runs nothing, after the checks of the arguments.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_ray_tracing_pipeline`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when no pipeline is bound in the pass,
    /// when `ray_generation` is not below the count of the ray generation
    /// records of the table, when an extent is larger than the largest number
    /// of thread groups of a compute dispatch times the largest size of a
    /// thread group along its axis, or when the three extents give more than
    /// 2^26 rays. Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// the pipeline reaches resources through handles and no resource table is
    /// attached to the encoder.
    pub fn dispatch_rays(&mut self, ray_generation: u32, size: [u32; 3]) -> Result<()> {
        let Some(bound) = &self.bound else {
            return Err(Error::invalid(
                Operation::DispatchRays,
                "no pipeline is bound in the pass",
            ));
        };
        check_heap_use(
            bound.heap,
            Pass::RayTracing {
                recording: self.recording,
                flags: bound.flags,
            },
            Operation::DispatchRays,
        )?;
        check_rays(
            ray_generation,
            bound.ray_generation_count,
            size,
            self.max_extents,
        )?;
        if size.contains(&0) {
            return Ok(());
        }
        {
            let mut recording = self.recording.borrow_mut();
            recording.mark_traced(bound.structures.clone());
            if bound.heap == HeapUse::Reads {
                recording.mark_entries_traced(bound.flags);
            }
        }
        let pass = self.raw.as_ptr();
        let [width, height, depth] = size;
        guard::call("IRayTracingPassEncoder::dispatchRays", || {
            // SAFETY: the pass is live and open while `self` lives, a
            // pipeline and a table are bound in it, the index names a ray
            // generation record of the table, and the extents are not 0 and
            // within the limits of the device.
            unsafe {
                IRayTracingPassEncoder::dispatchRays(pass, ray_generation, width, height, depth);
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::ptr::{self, NonNull};

    use slang_compiler::Stage;
    use slang_rhi_sys::IDevice;

    use super::{
        BuiltInIntersection, HitGroupDesc, RayTracingPassEncoder, RayTracingPipelineDesc,
        RayTracingPipelineFlags, RayTracingSizes, ShaderTableDesc, check_hit_groups,
        check_payload_sizes, check_program_stages, check_rays, check_table, check_table_binding,
        ray_extents, run_ray_tracing_pass,
    };
    use crate::ErrorKind;
    use crate::acceleration::{Recording, Retained, StateProbe, check_reads};
    use crate::device::DeviceType;
    use crate::error::{Error, Operation};
    use crate::fake::{Event, FakeAccelerationStructure, FakeEncoder, FakeRayTracingPass, Log};
    use crate::owned::Owned;
    use crate::parameters::Parameters;
    use crate::program::EntryPointRecord;
    use crate::resource_table::{FakeTable, prepare_pass};

    /// The flags of a pipeline that traces only triangles and boxes.
    const NO_FLAGS: RayTracingPipelineFlags = RayTracingPipelineFlags::empty();

    /// The largest extents of a dispatch of rays of the tests.
    const EXTENTS: [u64; 3] = [10, 20, 30];

    fn device() -> NonNull<IDevice> {
        NonNull::new(ptr::without_provenance_mut(8)).expect("non-zero")
    }

    fn record(name: &str, stage: Option<Stage>) -> EntryPointRecord {
        EntryPointRecord {
            name: name.to_owned(),
            stage,
        }
    }

    /// The entry points of a program with every ray tracing stage.
    fn program() -> Vec<EntryPointRecord> {
        vec![
            record("rayGen", Some(Stage::RayGeneration)),
            record("miss", Some(Stage::Miss)),
            record("hit", Some(Stage::ClosestHit)),
            record("anyHit", Some(Stage::AnyHit)),
            record("boxIntersect", Some(Stage::Intersection)),
            record("call", Some(Stage::Callable)),
        ]
    }

    fn assert_invalid<T: std::fmt::Debug>(
        result: crate::Result<T>,
        operation: Operation,
        fragment: &str,
    ) {
        let error = result.expect_err("the check refuses the input");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
        assert_eq!(error.operation(), operation, "{error}");
        assert!(error.to_string().contains(fragment), "{error}");
    }

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn the_descriptions_are_send_and_sync() {
        assert_send_sync::<HitGroupDesc<'static>>();
        assert_send_sync::<RayTracingPipelineDesc<'static>>();
        assert_send_sync::<ShaderTableDesc<'static>>();
    }

    #[test]
    fn the_description_of_a_pipeline_keeps_both_sizes_and_recurses_once_by_default() {
        let groups = [HitGroupDesc::new("triangles").with_closest_hit("hit")];
        let desc = RayTracingPipelineDesc::new(
            &groups,
            RayTracingSizes {
                max_payload_size: 16,
                max_attribute_size: 8,
            },
        );
        assert_eq!(
            (
                desc.sizes.max_payload_size,
                desc.sizes.max_attribute_size,
                desc.max_recursion
            ),
            (16, 8, 1)
        );
        assert_eq!(desc.with_max_recursion(31).max_recursion, 31);
        assert_eq!(desc.flags, NO_FLAGS);
        let flags = RayTracingPipelineFlags::SPHERES;
        assert_eq!(desc.with_flags(flags).with_max_recursion(2).flags, flags);
    }

    #[test]
    fn a_bind_gives_its_root_object_the_flags_of_the_pipeline() {
        let log = Log::new();
        let pass = FakeRayTracingPass::create(&log, "pass");
        for flags in [NO_FLAGS, RayTracingPipelineFlags::SPHERES] {
            // SAFETY: the fake pass lives until the test releases it below,
            // nothing else uses it during the call, and it never reads the
            // pipeline or the table pointer.
            let found = unsafe {
                run_ray_tracing_pass(pass, device(), EXTENTS, &RefCell::default(), |pass| {
                    pass.bind(
                        (
                            ptr::without_provenance_mut(64),
                            flags,
                            &Parameters::default(),
                        ),
                        ptr::without_provenance_mut(96),
                        1,
                        |root| crate::Result::Ok(root.pipeline_flags()),
                    )
                })
            }
            .expect("the bind succeeds");
            assert_eq!(found, Some(flags));
        }
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeRayTracingPass::release_raw(pass) };
    }

    #[test]
    fn run_ray_tracing_pass_ends_the_pass_after_the_closure_returns_its_value() {
        let log = Log::new();
        let pass = FakeRayTracingPass::create(&log, "pass");
        // SAFETY: the fake pass lives until the test releases it below, and
        // nothing else uses it during the call.
        let value = unsafe {
            run_ray_tracing_pass(pass, device(), EXTENTS, &RefCell::default(), |_| {
                crate::Result::Ok(5)
            })
        }
        .expect("the closure succeeds");
        assert_eq!(value, 5);
        assert_eq!(log.events(), [Event::call("pass", "end")]);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeRayTracingPass::release_raw(pass) };
    }

    #[test]
    fn dispatch_rays_without_a_bound_pipeline_fails_before_any_call() {
        let log = Log::new();
        let pass = FakeRayTracingPass::create(&log, "pass");
        // SAFETY: as in the tests above.
        let result = unsafe {
            run_ray_tracing_pass(pass, device(), EXTENTS, &RefCell::default(), |pass| {
                pass.dispatch_rays(0, [1, 1, 1])
            })
        };
        assert_invalid(result, Operation::DispatchRays, "no pipeline is bound");
        assert_eq!(log.events(), [Event::call("pass", "end")]);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeRayTracingPass::release_raw(pass) };
    }

    #[test]
    fn a_pipeline_that_reads_the_heap_dispatches_no_rays_without_an_attached_table() {
        let log = Log::new();
        let pass = FakeRayTracingPass::create(&log, "pass");
        // SAFETY: as in the tests above. The fake pass never reads the
        // pipeline or the table pointer.
        let result = unsafe {
            run_ray_tracing_pass(pass, device(), EXTENTS, &RefCell::default(), |pass| {
                pass.bind(
                    (
                        ptr::without_provenance_mut(64),
                        NO_FLAGS,
                        &Parameters::default().with_heap(&[]),
                    ),
                    ptr::without_provenance_mut(96),
                    1,
                    |_root| crate::Result::Ok(()),
                )?;
                pass.dispatch_rays(0, [1, 1, 1])
            })
        };
        assert_invalid(
            result,
            Operation::DispatchRays,
            "no resource table is attached",
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeRayTracingPass::release_raw(pass) };
    }

    #[test]
    fn a_bind_returns_the_value_of_its_closure_and_lets_the_pass_dispatch_rays_of_its_table() {
        let log = Log::new();
        let pass = FakeRayTracingPass::create(&log, "pass");
        // SAFETY: as in the tests above. The fake pass never reads the
        // pipeline or the table pointer.
        unsafe {
            run_ray_tracing_pass(pass, device(), EXTENTS, &RefCell::default(), |pass| {
                let value = pass.bind(
                    (
                        ptr::without_provenance_mut(64),
                        NO_FLAGS,
                        &Parameters::default(),
                    ),
                    ptr::without_provenance_mut(96),
                    2,
                    |_root| crate::Result::Ok(5),
                )?;
                assert_eq!(value, 5);
                pass.dispatch_rays(1, [2, 3, 4])
            })
        }
        .expect("the dispatch is recorded");
        assert_eq!(
            log.events(),
            [
                Event::bind_ray_tracing_pipeline("pass", 64, 96),
                Event::dispatch_rays("pass", 1, [2, 3, 4]),
                Event::call("pass", "end"),
            ]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeRayTracingPass::release_raw(pass) };
    }

    #[test]
    fn a_bind_that_leaves_a_parameter_unset_fails_and_the_pass_refuses_to_dispatch_rays() {
        let log = Log::new();
        let pass = FakeRayTracingPass::create(&log, "pass");
        let parameters = Parameters::fake(true, &[(0, 0, "`scene`")], 64);
        // SAFETY: as in the tests above. The fake pass never reads the
        // pipeline or the table pointer.
        unsafe {
            run_ray_tracing_pass(pass, device(), EXTENTS, &RefCell::default(), |pass| {
                let unrestricted = Parameters::default();
                let mut bind = |parameters| {
                    pass.bind(
                        (ptr::without_provenance_mut(64), NO_FLAGS, parameters),
                        ptr::without_provenance_mut(96),
                        1,
                        |_root| crate::Result::Ok(()),
                    )
                };
                bind(&unrestricted)?;
                assert_invalid(
                    bind(&parameters),
                    Operation::BindRayTracingPipeline,
                    "the parameter `scene` is not set",
                );
                assert_invalid(
                    pass.dispatch_rays(0, [1, 1, 1]),
                    Operation::DispatchRays,
                    "no pipeline is bound",
                );
                crate::Result::Ok(())
            })
        }
        .expect("the closure returns a value");
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeRayTracingPass::release_raw(pass) };
    }

    #[test]
    fn a_dispatch_past_the_records_of_the_table_or_the_limits_fails_before_any_call() {
        let log = Log::new();
        let pass = FakeRayTracingPass::create(&log, "pass");
        // SAFETY: as in the tests above. The fake pass never reads the
        // pipeline or the table pointer.
        let errors = unsafe {
            run_ray_tracing_pass(pass, device(), EXTENTS, &RefCell::default(), |pass| {
                pass.bind(
                    (
                        ptr::without_provenance_mut(64),
                        NO_FLAGS,
                        &Parameters::default(),
                    ),
                    ptr::without_provenance_mut(96),
                    1,
                    |_root| crate::Result::Ok(()),
                )?;
                let index = pass
                    .dispatch_rays(1, [1, 1, 1])
                    .expect_err("past the records");
                let extent = pass
                    .dispatch_rays(0, [11, 1, 1])
                    .expect_err("past the limit");
                crate::Result::Ok([index, extent])
            })
        }
        .expect("the closure returns both errors");
        assert!(
            errors[0]
                .to_string()
                .contains("record 1 is past the 1 records"),
            "{}",
            errors[0]
        );
        assert!(
            errors[1].to_string().contains("11 rays along x"),
            "{}",
            errors[1]
        );
        assert_eq!(
            log.events(),
            [
                Event::bind_ray_tracing_pipeline("pass", 64, 96),
                Event::call("pass", "end"),
            ]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeRayTracingPass::release_raw(pass) };
    }

    #[test]
    fn an_empty_dispatch_of_rays_is_checked_and_makes_no_native_call() {
        let log = Log::new();
        let pass = FakeRayTracingPass::create(&log, "pass");
        // SAFETY: as in the tests above. The fake pass never reads the
        // pipeline or the table pointer.
        let errors = unsafe {
            run_ray_tracing_pass(pass, device(), EXTENTS, &RefCell::default(), |pass| {
                let unbound = pass
                    .dispatch_rays(0, [0, 1, 1])
                    .expect_err("nothing is bound");
                pass.bind(
                    (
                        ptr::without_provenance_mut(64),
                        NO_FLAGS,
                        &Parameters::default(),
                    ),
                    ptr::without_provenance_mut(96),
                    1,
                    |_root| crate::Result::Ok(()),
                )?;
                for size in [[0, 1, 1], [1, 0, 1], [1, 1, 0]] {
                    pass.dispatch_rays(0, size)?;
                }
                let index = pass
                    .dispatch_rays(1, [0, 1, 1])
                    .expect_err("past the records");
                let extent = pass
                    .dispatch_rays(0, [0, 21, 1])
                    .expect_err("past the limit");
                crate::Result::Ok([unbound.kind(), index.kind(), extent.kind()])
            })
        }
        .expect("the empty dispatches succeed");
        assert_eq!(errors, [ErrorKind::InvalidArgument; 3]);
        assert_eq!(
            log.events(),
            [
                Event::bind_ray_tracing_pipeline("pass", 64, 96),
                Event::call("pass", "end"),
            ]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeRayTracingPass::release_raw(pass) };
    }

    #[test]
    fn a_failed_bind_after_a_successful_one_refuses_dispatch() {
        let log = Log::new();
        let pass = FakeRayTracingPass::create(&log, "pass");
        // SAFETY: as in the tests above. The fake pass never reads the
        // pipeline or the table pointer.
        let result = unsafe {
            run_ray_tracing_pass(pass, device(), EXTENTS, &RefCell::default(), |pass| {
                pass.bind(
                    (
                        ptr::without_provenance_mut(64),
                        NO_FLAGS,
                        &Parameters::default(),
                    ),
                    ptr::without_provenance_mut(96),
                    1,
                    |_root| crate::Result::Ok(()),
                )?;
                FakeRayTracingPass::answer_binds_with_null(pass.raw);
                let bind = pass
                    .bind(
                        (
                            ptr::without_provenance_mut(128),
                            NO_FLAGS,
                            &Parameters::default(),
                        ),
                        ptr::without_provenance_mut(160),
                        1,
                        |_root| crate::Result::Ok(()),
                    )
                    .expect_err("the fake returns no root object");
                assert_eq!(bind.kind(), ErrorKind::Failed);
                pass.dispatch_rays(0, [1, 1, 1])
            })
        };
        assert_invalid(result, Operation::DispatchRays, "no pipeline is bound");
        assert_eq!(
            log.events(),
            [
                Event::bind_ray_tracing_pipeline("pass", 64, 96),
                Event::bind_ray_tracing_pipeline("pass", 128, 160),
                Event::call("pass", "end"),
            ]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeRayTracingPass::release_raw(pass) };
    }

    #[test]
    fn a_closure_that_fails_or_panics_in_a_bind_leaves_dispatch_refused_until_the_next_bind() {
        let log = Log::new();
        let pass = FakeRayTracingPass::create(&log, "pass");
        let pipeline = ptr::without_provenance_mut(64);
        let table = ptr::without_provenance_mut(96);
        // SAFETY: as in the tests above. The fake pass never reads the
        // pipeline or the table pointer.
        let result = unsafe {
            run_ray_tracing_pass(pass, device(), EXTENTS, &RefCell::default(), |pass| {
                pass.bind(
                    (pipeline, NO_FLAGS, &Parameters::default()),
                    table,
                    1,
                    |_root| crate::Result::Ok(()),
                )?;
                let failure = pass.bind(
                    (pipeline, NO_FLAGS, &Parameters::default()),
                    table,
                    1,
                    |_root| -> crate::Result<()> {
                        Err(Error::invalid(Operation::SetData, "a failure"))
                    },
                );
                assert_invalid(failure, Operation::SetData, "a failure");
                let refused = pass.dispatch_rays(0, [1, 1, 1]);
                assert_invalid(refused, Operation::DispatchRays, "no pipeline is bound");
                pass.bind(
                    (pipeline, NO_FLAGS, &Parameters::default()),
                    table,
                    1,
                    |_root| crate::Result::Ok(()),
                )?;
                pass.dispatch_rays(0, [1, 1, 1])?;
                catch_unwind(AssertUnwindSafe(|| {
                    pass.bind(
                        (pipeline, NO_FLAGS, &Parameters::default()),
                        table,
                        1,
                        |_root| -> crate::Result<()> {
                            std::panic::resume_unwind(Box::new("a panic of the closure"))
                        },
                    )
                }))
                .expect_err("the panic continues");
                pass.dispatch_rays(0, [2, 1, 1])
            })
        };
        assert_invalid(result, Operation::DispatchRays, "no pipeline is bound");
        assert_eq!(
            log.events(),
            [
                Event::bind_ray_tracing_pipeline("pass", 64, 96),
                Event::bind_ray_tracing_pipeline("pass", 64, 96),
                Event::bind_ray_tracing_pipeline("pass", 64, 96),
                Event::dispatch_rays("pass", 0, [1, 1, 1]),
                Event::bind_ray_tracing_pipeline("pass", 64, 96),
                Event::call("pass", "end"),
            ]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeRayTracingPass::release_raw(pass) };
    }

    #[test]
    fn check_rays_accepts_the_limits_and_refuses_each_bound() {
        check_rays(1, 2, [10, 20, 30], EXTENTS).expect("at the limits");
        check_rays(0, 1, [0, 0, 0], EXTENTS).expect("no rays");
        check_rays(0, 1, [1 << 26, 1, 1], [0; 3]).expect("no reported extent");
        let operation = Operation::DispatchRays;
        assert_invalid(
            check_rays(2, 2, [1, 1, 1], EXTENTS),
            operation,
            "record 2 is past the 2 records",
        );
        assert_invalid(check_rays(0, 1, [11, 1, 1], EXTENTS), operation, "along x");
        assert_invalid(check_rays(0, 1, [1, 21, 1], EXTENTS), operation, "along y");
        assert_invalid(check_rays(0, 1, [1, 1, 31], EXTENTS), operation, "along z");
        let wide = [u64::MAX; 3];
        check_rays(0, 1, [1 << 26, 1, 1], wide).expect("the largest dispatch");
        check_rays(0, 1, [1 << 13, 1 << 13, 1], wide).expect("the largest square");
        for size in [[1 << 26, 2, 1], [1 << 13, 1 << 13, 2], [u32::MAX; 3]] {
            assert_invalid(
                check_rays(0, 1, size, wide),
                operation,
                "rays of one dispatch",
            );
        }
    }

    #[test]
    fn ray_extents_multiplies_the_groups_and_the_group_size_of_each_axis() {
        assert_eq!(ray_extents([2, 3, 5], [7, 11, 13]), [14, 33, 65]);
        assert_eq!(ray_extents([0, 3, 5], [7, 11, 0]), [0, 33, 0]);
        assert_eq!(ray_extents([0; 3], [0; 3]), [0; 3]);
        assert_eq!(
            ray_extents([u32::MAX, 65535, 1], [u32::MAX, 1024, 64]),
            [u64::from(u32::MAX) * u64::from(u32::MAX), 65535 * 1024, 64]
        );
    }

    #[test]
    fn check_program_stages_takes_ray_tracing_stages_with_a_ray_generation_entry_point() {
        check_program_stages(&program()).expect("every ray tracing stage");
        let operation = Operation::CreateRayTracingPipeline;
        assert_invalid(
            check_program_stages(&program()[1..]),
            operation,
            "no entry point of the stage RayGeneration",
        );
        for (stage, shown) in [
            (Some(Stage::Compute), "Some(Compute)"),
            (Some(Stage::Fragment), "Some(Fragment)"),
            (None, "None"),
        ] {
            let mut entry_points = program();
            entry_points.push(record("other", stage));
            assert_invalid(
                check_program_stages(&entry_points),
                operation,
                &format!("\"other\" of the shader program has the stage {shown}"),
            );
        }
    }

    /// Binds a pipeline without flags whose root object binds `structures`, and
    /// whose closure then returns `result`.
    fn bind(
        pass: &mut RayTracingPassEncoder<'_>,
        structures: &[&Retained],
        result: crate::Result<()>,
    ) -> crate::Result<()> {
        let recording = pass.recording;
        pass.bind(
            (
                ptr::without_provenance_mut(64),
                NO_FLAGS,
                &Parameters::default(),
            ),
            ptr::without_provenance_mut(96),
            1,
            |root| {
                for structure in structures {
                    recording
                        .borrow_mut()
                        .retain((*structure).clone(), root.pipeline_flags());
                }
                result
            },
        )
    }

    /// Returns a fake structure with the state of `probe`.
    fn retained(log: &Log, probe: &StateProbe) -> Retained {
        let raw = FakeAccelerationStructure::create(log, "structure");
        // SAFETY: the new fake structure carries one reference, which `adopt`
        // takes.
        probe.retained(unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null"))
    }

    /// Commands of a pass that may bind a structure of triangles and one of
    /// spheres, in this order.
    type Commands = fn(&mut RayTracingPassEncoder<'_>, &Retained, &Retained) -> crate::Result<()>;

    /// Returns whether a submission refuses a pass of `commands`, whose
    /// pipelines lack the flag of spheres.
    fn is_refused(commands: Commands) -> bool {
        let log = Log::new();
        let (plain, spheres) = (StateProbe::default(), StateProbe::default());
        spheres
            .build_with(RayTracingPipelineFlags::SPHERES, &[])
            .apply();
        let (plain, spheres) = (retained(&log, &plain), retained(&log, &spheres));
        let recording = RefCell::default();
        let pass = FakeRayTracingPass::create(&log, "pass");
        // SAFETY: the fake pass lives until the test releases it below,
        // nothing else uses it during the call, and it never reads the
        // pipeline or the table pointer.
        unsafe {
            run_ray_tracing_pass(pass, device(), EXTENTS, &recording, |pass| {
                commands(pass, &plain, &spheres)
            })
        }
        .expect("the commands record");
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeRayTracingPass::release_raw(pass) };
        check_reads(&[recording.into_inner()]).is_err()
    }

    #[test]
    fn a_submission_checks_the_flags_against_each_structure_that_a_dispatch_traces() {
        const RAYS: [u32; 3] = [1, 1, 1];
        let cases: [(&str, Commands); 6] = [
            ("one dispatch", |pass, _plain, spheres| {
                bind(pass, &[spheres], Ok(()))?;
                pass.dispatch_rays(0, RAYS)
            }),
            ("the second of two structures", |pass, plain, spheres| {
                bind(pass, &[plain, spheres], Ok(()))?;
                pass.dispatch_rays(0, RAYS)
            }),
            (
                "a dispatch after an empty and a refused one",
                |pass, _plain, spheres| {
                    bind(pass, &[spheres], Ok(()))?;
                    pass.dispatch_rays(0, [1, 0, 1])?;
                    pass.dispatch_rays(1, RAYS)
                        .expect_err("the table has one record");
                    pass.dispatch_rays(0, RAYS)
                },
            ),
            (
                "several dispatches and a later bind",
                |pass, plain, spheres| {
                    bind(pass, &[spheres], Ok(()))?;
                    pass.dispatch_rays(0, RAYS)?;
                    pass.dispatch_rays(0, RAYS)?;
                    bind(pass, &[plain], Ok(()))?;
                    pass.dispatch_rays(0, RAYS)
                },
            ),
            (
                "a dispatch before a bind that fails",
                |pass, plain, spheres| {
                    bind(pass, &[spheres], Ok(()))?;
                    pass.dispatch_rays(0, RAYS)?;
                    bind(pass, &[plain], Err(failure())).expect_err("the closure fails");
                    Ok(())
                },
            ),
            ("a bind after one that fails", |pass, plain, spheres| {
                bind(pass, &[plain], Err(failure())).expect_err("the closure fails");
                bind(pass, &[spheres], Ok(()))?;
                pass.dispatch_rays(0, RAYS)
            }),
        ];
        for (what, commands) in cases {
            assert!(is_refused(commands), "{what}");
        }
    }

    #[test]
    fn a_submission_checks_no_flags_against_a_structure_that_no_dispatch_traces() {
        const RAYS: [u32; 3] = [1, 1, 1];
        let cases: [(&str, Commands); 6] = [
            ("no dispatch", |pass, _plain, spheres| {
                bind(pass, &[spheres], Ok(()))
            }),
            ("an empty dispatch", |pass, _plain, spheres| {
                bind(pass, &[spheres], Ok(()))?;
                pass.dispatch_rays(0, [0, 1, 1])
            }),
            ("a refused dispatch", |pass, _plain, spheres| {
                bind(pass, &[spheres], Ok(()))?;
                pass.dispatch_rays(1, RAYS)
                    .expect_err("the table has one record");
                Ok(())
            }),
            (
                "a bind that another one replaces",
                |pass, plain, spheres| {
                    bind(pass, &[spheres], Ok(()))?;
                    bind(pass, &[plain], Ok(()))?;
                    pass.dispatch_rays(0, RAYS)
                },
            ),
            (
                "a bind that fails before another one",
                |pass, plain, spheres| {
                    bind(pass, &[spheres], Err(failure())).expect_err("the closure fails");
                    bind(pass, &[plain], Ok(()))?;
                    pass.dispatch_rays(0, RAYS)
                },
            ),
            (
                "a bind that one that fails replaces",
                |pass, plain, spheres| {
                    bind(pass, &[spheres], Ok(()))?;
                    bind(pass, &[plain], Err(failure())).expect_err("the closure fails");
                    pass.dispatch_rays(0, RAYS)
                        .expect_err("no pipeline is bound");
                    Ok(())
                },
            ),
        ];
        for (what, commands) in cases {
            assert!(!is_refused(commands), "{what}");
        }
    }

    /// Runs `commands` in a pass with an attached table of `structures`, and
    /// returns its recording.
    fn pass_with_entries(
        log: &Log,
        structures: &[&Retained],
        commands: impl FnOnce(&mut RayTracingPassEncoder<'_>) -> crate::Result<()>,
    ) -> Recording {
        let mut table = FakeTable::new(1);
        for (structure, value) in structures.iter().zip(1..) {
            table.add_structure(value, structure);
        }
        let recording: RefCell<Recording> = RefCell::default();
        *recording.borrow_mut().attachments_mut() = table.attached();
        let encoder = FakeEncoder::create(log, "encoder");
        let pass = FakeRayTracingPass::create(log, "pass");
        let operation = Operation::BeginRayTracingPass;
        // SAFETY: the fake encoder lives until the test releases it below, and
        // it has no pass.
        unsafe { prepare_pass(encoder, &recording, &[], operation) }.expect("the entries agree");
        // SAFETY: as in the tests above. The fake pass never reads the
        // pipeline or the table pointer.
        unsafe { run_ray_tracing_pass(pass, device(), EXTENTS, &recording, commands) }
            .expect("the commands record");
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeRayTracingPass::release_raw(pass) };
        // SAFETY: as above.
        unsafe { FakeEncoder::release_raw(encoder) };
        recording.into_inner()
    }

    /// Binds a pipeline of the flags `flags` with `parameters`, which binds no
    /// structure, and dispatches `size` rays.
    fn trace(
        pass: &mut RayTracingPassEncoder<'_>,
        flags: RayTracingPipelineFlags,
        parameters: &Parameters,
        size: [u32; 3],
    ) -> crate::Result<()> {
        pass.bind(
            (ptr::without_provenance_mut(64), flags, parameters),
            ptr::without_provenance_mut(96),
            1,
            |_root| crate::Result::Ok(()),
        )?;
        pass.dispatch_rays(0, size)
    }

    #[track_caller]
    fn assert_lacks(recordings: &[Recording], missing: &str) {
        assert_invalid(
            check_reads(recordings),
            Operation::Submit,
            &format!("need the ray tracing pipeline flags {missing}, which"),
        );
    }

    #[test]
    fn a_submission_checks_the_flags_against_each_entry_that_a_pipeline_can_reach() {
        const SPHERES: RayTracingPipelineFlags = RayTracingPipelineFlags::SPHERES;
        const STRANDS: RayTracingPipelineFlags = RayTracingPipelineFlags::LINEAR_SWEPT_SPHERES;
        const RAYS: [u32; 3] = [1, 1, 1];
        let log = Log::new();
        let heap = Parameters::default().with_heap(&[]);
        let plain = retained(&log, &StateProbe::default());
        for (flag, name) in [(SPHERES, "SPHERES"), (STRANDS, "LINEAR_SWEPT_SPHERES")] {
            let (probe, bottom) = (StateProbe::default(), StateProbe::default());
            bottom.build_with(flag, &[]).apply();
            probe
                .build_with(NO_FLAGS, &[retained(&log, &bottom)])
                .apply();
            let entry = retained(&log, &probe);
            let traced = |flags: &[RayTracingPipelineFlags]| {
                pass_with_entries(&log, &[&plain, &entry], |pass| {
                    flags
                        .iter()
                        .try_for_each(|flags| trace(pass, *flags, &heap, RAYS))
                })
            };
            check_reads(&[traced(&[flag])]).expect("the pipeline has the flag");
            check_reads(&[traced(&[flag, SPHERES | STRANDS])]).expect("both have the flag");
            assert_lacks(&[traced(&[NO_FLAGS])], name);
            assert_lacks(&[traced(&[SPHERES | STRANDS, NO_FLAGS])], name);
            assert_lacks(&[traced(&[NO_FLAGS, flag])], name);
            assert_lacks(&[traced(&[flag]), traced(&[NO_FLAGS])], name);
        }
    }

    #[test]
    fn a_submission_checks_no_flags_against_an_entry_that_no_dispatch_can_reach() {
        const RAYS: [u32; 3] = [1, 1, 1];
        let log = Log::new();
        let probe = StateProbe::default();
        probe
            .build_with(RayTracingPipelineFlags::SPHERES, &[])
            .apply();
        let entry = retained(&log, &probe);
        let (heap, bound) = (Parameters::default().with_heap(&[]), Parameters::default());
        for (what, parameters, size) in [
            ("a pipeline without handles", &bound, RAYS),
            ("an empty dispatch", &heap, [1, 0, 1]),
        ] {
            let recording = pass_with_entries(&log, &[&entry], |pass| {
                trace(pass, NO_FLAGS, parameters, size)
            });
            check_reads(&[recording]).expect(what);
        }
    }

    #[test]
    fn a_submission_checks_the_flags_against_the_contents_of_an_entry_at_its_pass() {
        const RAYS: [u32; 3] = [1, 1, 1];
        let log = Log::new();
        let heap = Parameters::default().with_heap(&[]);
        let (top, bottom) = (StateProbe::default(), StateProbe::default());
        let names = [retained(&log, &bottom)];
        bottom.recording().apply();
        top.build_with(NO_FLAGS, &names).apply();
        let entry = retained(&log, &top);
        let traced =
            || pass_with_entries(&log, &[&entry], |pass| trace(pass, NO_FLAGS, &heap, RAYS));
        let rebuilt = || {
            [
                bottom.build_with(RayTracingPipelineFlags::SPHERES, &[]),
                top.build_with(NO_FLAGS, &names),
            ]
        };
        let recorded = traced();
        check_reads(std::slice::from_ref(&recorded)).expect("no contents need a flag");
        let [first, second] = rebuilt();
        assert_lacks(&[first, second, traced()], "SPHERES");
        let [first, second] = rebuilt();
        check_reads(&[traced(), first, second]).expect("the rebuild follows the pass");
        rebuilt().into_iter().for_each(Recording::apply);
        assert_lacks(&[recorded], "SPHERES");
    }

    fn failure() -> Error {
        Error::invalid(Operation::SetData, "a failure")
    }

    #[test]
    fn check_payload_sizes_takes_multiples_of_4_within_their_bounds() {
        for (payload, attributes) in [(4, 4), (16, 32), (128, 8)] {
            check_payload_sizes(payload, attributes).expect("valid sizes");
        }
        let operation = Operation::CreateRayTracingPipeline;
        for payload in [0, 2, 6] {
            assert_invalid(
                check_payload_sizes(payload, 8),
                operation,
                &format!("the largest payload size {payload} "),
            );
        }
        for attributes in [0, 2, 6, 36] {
            assert_invalid(
                check_payload_sizes(16, attributes),
                operation,
                &format!("the largest attribute size {attributes} "),
            );
        }
    }

    #[test]
    fn a_hit_group_with_a_built_in_intersection_has_its_name_only_on_optix() {
        let group = HitGroupDesc::new("spheres")
            .with_closest_hit("hit")
            .with_built_in_intersection(BuiltInIntersection::Spheres);
        for (device_type, name) in [
            (
                DeviceType::Cuda,
                Some(c"__builtin_intersection__sphere".to_owned()),
            ),
            (DeviceType::Vulkan, None),
            (DeviceType::D3d12, None),
        ] {
            let names = check_hit_groups(
                &[group],
                &program(),
                RayTracingPipelineFlags::SPHERES,
                device_type,
            )
            .expect("a valid group");
            assert_eq!(names[0].intersection, name, "{device_type:?}");
        }
        assert_invalid(
            check_hit_groups(
                &[group],
                &program(),
                RayTracingPipelineFlags::empty(),
                DeviceType::Vulkan,
            ),
            Operation::CreateRayTracingPipeline,
            "the pipeline flag SPHERES",
        );
        let alone =
            HitGroupDesc::new("spheres").with_built_in_intersection(BuiltInIntersection::Spheres);
        assert_invalid(
            check_hit_groups(
                &[alone],
                &program(),
                RayTracingPipelineFlags::SPHERES,
                DeviceType::Vulkan,
            ),
            Operation::CreateRayTracingPipeline,
            "names no closest-hit, any-hit, or intersection entry point",
        );
    }

    #[test]
    fn check_hit_groups_returns_the_names_of_each_group_in_order() {
        let groups = [
            HitGroupDesc::new("triangles").with_closest_hit("hit"),
            HitGroupDesc::new("boxes")
                .with_intersection("boxIntersect")
                .with_any_hit("anyHit"),
        ];
        let names = check_hit_groups(
            &groups,
            &program(),
            RayTracingPipelineFlags::empty(),
            DeviceType::Vulkan,
        )
        .expect("valid groups");
        assert_eq!(names.len(), 2);
        assert_eq!(names[0].name.to_str(), Ok("triangles"));
        assert_eq!(
            names[0].closest_hit.as_ref().map(|name| name.to_str()),
            Some(Ok("hit"))
        );
        assert!(names[0].any_hit.is_none() && names[0].intersection.is_none());
        let raw = names[1].to_raw();
        assert!(raw.closestHitEntryPoint.is_null());
        assert_eq!(raw.hitGroupName, names[1].name.as_ptr());
        assert_eq!(
            raw.anyHitEntryPoint,
            names[1]
                .any_hit
                .as_ref()
                .map_or(ptr::null(), |name| name.as_ptr())
        );
        assert_eq!(
            raw.intersectionEntryPoint,
            names[1]
                .intersection
                .as_ref()
                .map_or(ptr::null(), |name| name.as_ptr())
        );
        assert!(
            check_hit_groups(
                &[],
                &program(),
                RayTracingPipelineFlags::empty(),
                DeviceType::Vulkan
            )
            .expect("no group")
            .is_empty()
        );
    }

    #[test]
    fn check_hit_groups_refuses_each_invalid_group() {
        let operation = Operation::CreateRayTracingPipeline;
        let valid = HitGroupDesc::new("triangles").with_closest_hit("hit");
        let cases = [
            (
                HitGroupDesc::new("").with_closest_hit("hit"),
                "has an empty name",
            ),
            (
                HitGroupDesc::new("tri\0angles").with_closest_hit("hit"),
                "which holds a NUL byte",
            ),
            (valid, "of an earlier hit group"),
            (
                HitGroupDesc::new("miss").with_closest_hit("hit"),
                "of an entry point of the shader program",
            ),
            (HitGroupDesc::new("empty"), "names no closest-hit"),
            (
                HitGroupDesc::new("unknown").with_closest_hit("missing"),
                "\"missing\", which is not an entry point",
            ),
            (
                HitGroupDesc::new("wrong").with_closest_hit("miss"),
                "the closest-hit entry point of the hit group 1 names the entry point \"miss\", whose stage is [Some(Miss)] and not ClosestHit",
            ),
            (
                HitGroupDesc::new("wrong").with_any_hit("hit"),
                "whose stage is [Some(ClosestHit)] and not AnyHit",
            ),
            (
                HitGroupDesc::new("wrong").with_intersection("anyHit"),
                "whose stage is [Some(AnyHit)] and not Intersection",
            ),
            (
                HitGroupDesc::new("wrong").with_closest_hit(""),
                "the closest-hit entry point of the hit group 1 has an empty name",
            ),
            (
                HitGroupDesc::new("wrong").with_any_hit("any\0Hit"),
                "the any-hit entry point of the hit group 1 has the name",
            ),
        ];
        for (group, fragment) in cases {
            assert_invalid(
                check_hit_groups(
                    &[valid, group],
                    &program(),
                    RayTracingPipelineFlags::empty(),
                    DeviceType::Vulkan,
                ),
                operation,
                fragment,
            );
        }
    }

    #[test]
    fn check_table_returns_the_names_of_each_list() {
        let desc = ShaderTableDesc::new(&["rayGen"])
            .with_miss(&["miss", "miss"])
            .with_hit_groups(&["triangles", "boxes"])
            .with_callable(&["call"]);
        let names = check_table(&desc, &program()).expect("a valid table");
        let strings = |names: &[std::ffi::CString]| -> Vec<String> {
            names
                .iter()
                .map(|name| name.to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(strings(&names.ray_generation), ["rayGen"]);
        assert_eq!(strings(&names.miss), ["miss", "miss"]);
        assert_eq!(strings(&names.hit_groups), ["triangles", "boxes"]);
        assert_eq!(strings(&names.callable), ["call"]);
    }

    #[test]
    fn check_table_refuses_each_invalid_record() {
        let operation = Operation::CreateShaderTable;
        let ray_generation: &[&str] = &["rayGen"];
        assert_invalid(
            check_table(&ShaderTableDesc::new(&[]), &program()),
            operation,
            "no ray generation entry point",
        );
        let cases = [
            (
                ShaderTableDesc::new(&["miss"]),
                "the ray generation record 0 names the entry point \"miss\", whose stage is [Some(Miss)] and not RayGeneration",
            ),
            (
                ShaderTableDesc::new(&["unknown"]),
                "\"unknown\", which is not an entry point",
            ),
            (
                ShaderTableDesc::new(ray_generation).with_miss(&["rayGen"]),
                "the miss record 0 names the entry point \"rayGen\"",
            ),
            (
                ShaderTableDesc::new(ray_generation).with_callable(&["miss"]),
                "the callable record 0 names the entry point \"miss\"",
            ),
            (
                ShaderTableDesc::new(ray_generation).with_miss(&["miss", ""]),
                "the miss record 1 has an empty name",
            ),
            (
                ShaderTableDesc::new(&["ray\0Gen"]),
                "the ray generation record 0 has the name",
            ),
            (
                ShaderTableDesc::new(ray_generation).with_hit_groups(&[""]),
                "the hit group record 0 has an empty name",
            ),
            (
                ShaderTableDesc::new(ray_generation).with_hit_groups(&["a\0b"]),
                "which holds a NUL byte",
            ),
        ];
        for (desc, fragment) in cases {
            assert_invalid(check_table(&desc, &program()), operation, fragment);
        }
    }

    #[test]
    fn check_table_binding_takes_a_table_of_the_program_with_hit_groups_of_the_pipeline() {
        let pipeline = [String::from("triangles"), String::from("boxes")];
        check_table_binding(true, &[String::from("boxes")], &pipeline).expect("a known group");
        check_table_binding(true, &[], &pipeline).expect("no group");
        let operation = Operation::BindRayTracingPipeline;
        assert_invalid(
            check_table_binding(false, &[], &pipeline),
            operation,
            "from another shader program",
        );
        assert_invalid(
            check_table_binding(true, &[String::from("spheres")], &pipeline),
            operation,
            "the hit group \"spheres\", which the pipeline does not have",
        );
    }
}
