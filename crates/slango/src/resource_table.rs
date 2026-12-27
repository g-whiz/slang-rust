use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::__private::HandleElement;
use crate::acceleration::{Needs, ReadUpdates, Tlas};
use crate::backend;
use crate::buffer::Buffer;
use crate::device::Device;
use crate::error::{Error, ErrorKind, Result};
use crate::layout::Access;
use crate::marshal::sealed::SealedElement;
use crate::marshal::{
    self, BufferElement, BufferElementType, Element, HandleValueType, SealedBufferElement,
};
use crate::sampler::Sampler;
use crate::texture::Texture;

const CREATE: &str = "create a resource table";
pub(crate) const ADD: &str = "add an entry to a resource table";

/// The number of bytes that a handle takes in the memory of a shader.
const HANDLE_SIZE: usize = 8;

/// The numbers of descriptors that a [`Device`] reserves for the entries of
/// every [`ResourceTable`] of the device together.
///
/// A descriptor is the record through which a shader finds one resource. The
/// defaults are 1024 buffers, 1024 textures, 128 samplers, 1024 combined
/// texture-samplers, and 128 acceleration structures. A device takes the
/// numbers when it opens, from [`DeviceOptions::with_bindless_limits`], and
/// they do not grow later.
///
/// [`DeviceOptions::with_bindless_limits`]: crate::DeviceOptions::with_bindless_limits
///
/// # Examples
///
/// This example describes a device whose tables hold up to 20000 textures:
///
/// ```
/// use slango::{BindlessLimits, DeviceOptions};
///
/// let limits = BindlessLimits::new().with_textures(20_000);
/// let options = DeviceOptions::default().with_bindless_limits(limits);
/// assert_eq!(options.bindless_limits, Some(limits));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct BindlessLimits {
    /// The number of buffers, those that a shader only reads and those that
    /// it writes together.
    pub buffers: u32,
    /// The number of textures.
    pub textures: u32,
    /// The number of samplers.
    pub samplers: u32,
    /// The number of combined texture-samplers. No [`ResourceTable`] issues a
    /// handle of one, but the device reserves the descriptors, so a program
    /// can lower the number to leave more of the largest sum to the others.
    pub combined_texture_samplers: u32,
    /// The number of acceleration structures. On Vulkan, the handle of an
    /// acceleration structure takes no descriptor, so the number does not
    /// limit the entries there.
    pub acceleration_structures: u32,
}

impl Default for BindlessLimits {
    fn default() -> Self {
        Self::new()
    }
}

impl BindlessLimits {
    /// Returns the default numbers, which [`BindlessLimits`] lists.
    ///
    /// # Examples
    ///
    /// See the example of [`BindlessLimits`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            buffers: 1024,
            textures: 1024,
            samplers: 128,
            combined_texture_samplers: 1024,
            acceleration_structures: 128,
        }
    }

    /// Returns the limits with `count` buffers.
    ///
    /// # Examples
    ///
    /// See the example of [`BindlessLimits`].
    #[must_use]
    pub const fn with_buffers(mut self, count: u32) -> Self {
        self.buffers = count;
        self
    }

    /// Returns the limits with `count` textures.
    ///
    /// # Examples
    ///
    /// See the example of [`BindlessLimits`].
    #[must_use]
    pub const fn with_textures(mut self, count: u32) -> Self {
        self.textures = count;
        self
    }

    /// Returns the limits with `count` samplers.
    ///
    /// # Examples
    ///
    /// See the example of [`BindlessLimits`].
    #[must_use]
    pub const fn with_samplers(mut self, count: u32) -> Self {
        self.samplers = count;
        self
    }

    /// Returns the limits with `count` combined texture-samplers.
    ///
    /// # Examples
    ///
    /// See the example of [`BindlessLimits`].
    #[must_use]
    pub const fn with_combined_texture_samplers(mut self, count: u32) -> Self {
        self.combined_texture_samplers = count;
        self
    }

    /// Returns the limits with `count` acceleration structures.
    ///
    /// # Examples
    ///
    /// See the example of [`BindlessLimits`].
    #[must_use]
    pub const fn with_acceleration_structures(mut self, count: u32) -> Self {
        self.acceleration_structures = count;
        self
    }
}

/// A list of resources that a shader reaches through handles, also called
/// bindless resources.
///
/// A call binds one resource to one parameter of the shader. A table instead
/// holds any number of buffers, textures, samplers, and acceleration
/// structures, and gives a small handle for each. A program writes the handles
/// into a [`Buffer`] or sets them as parameters, and the shader, which
/// declares each as a `DescriptorHandle<T>`, picks a resource while it runs,
/// such as the texture of the material that a ray hits.
///
/// | Method | Handle | Slang type |
/// | --- | --- | --- |
/// | [`ResourceTable::add_buffer`] | [`BufferHandle<T>`] | `DescriptorHandle<StructuredBuffer<S>>` |
/// | [`ResourceTable::add_read_write_buffer`] | [`RwBufferHandle<T>`] | `DescriptorHandle<RWStructuredBuffer<S>>` |
/// | [`ResourceTable::add_texture`] | [`TextureHandle`] | `DescriptorHandle<Texture2D>` |
/// | [`ResourceTable::add_sampler`] | [`SamplerHandle`] | `DescriptorHandle<SamplerState>` |
/// | [`ResourceTable::add_tlas`] | [`TlasHandle`] | `DescriptorHandle<RaytracingAccelerationStructure>` |
///
/// Give the table to each call that runs such a shader with
/// [`Call::resources`](crate::Call::resources),
/// [`Draw::resources`](crate::Draw::resources), or
/// [`Trace::resources`](crate::Trace::resources). The documentation of
/// `Call::resources` lists what the shader has to keep to, which nothing
/// checks.
///
/// To add a resource again returns the handle that it has and adds no entry.
/// Add every entry before you record the first command of a
/// [`Batch`](crate::Batch) with the table, because the first addition after a
/// recording copies the whole list of entries while a recorded command holds
/// it.
///
/// The table keeps every entry alive, so a program can drop its own handles to
/// the resources. It can also drop the table as soon as the call that uses it
/// has returned, although the GPU may still run the work. No entry can be
/// removed. To free the entries, drop the table. Their descriptors count
/// against the [`BindlessLimits`] of the device until a wait for the GPU, such
/// as [`Buffer::read`], follows the drop.
///
/// A table is neither [`Send`] nor [`Sync`], because it holds GPU objects of
/// its [`Device`], which stay on the thread that created them. This program
/// does not compile, because a table is not `Send`:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slango::ResourceTable>();
/// ```
///
/// This program does not compile either, because a table is not `Sync`:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slango::ResourceTable>();
/// ```
///
/// # Examples
///
/// This example sums the elements of two buffers of different lengths in one
/// dispatch. It needs the feature `rhi` and a GPU with bindless resources at
/// run time, so it is compiled but not run:
///
/// ```no_run
/// use slango::{Buffer, Device, DeviceOptions, ResourceTable};
///
/// let device = Device::new(&DeviceOptions::default())?;
/// let module = device.load_module_from_source(
///     "sums",
///     r#"
///         StructuredBuffer<DescriptorHandle<StructuredBuffer<float>>> lists;
///         StructuredBuffer<uint> lengths;
///         RWStructuredBuffer<float> sums;
///
///         [shader("compute")]
///         [numthreads(1, 1, 1)]
///         void sum(uint3 id : SV_DispatchThreadID)
///         {
///             float sum = 0;
///             for (uint i = 0; i < lengths[id.x]; ++i)
///                 sum += nonuniform(lists[id.x])[i];
///             sums[id.x] = sum;
///         }
///     "#,
/// )?;
/// let mut table = ResourceTable::new(&device)?;
/// let short = table.add_buffer(&Buffer::from_slice(&device, &[1.0_f32, 2.0])?)?;
/// let long = table.add_buffer(&Buffer::from_slice(&device, &[1.0_f32, 2.0, 3.0])?)?;
/// let lists = Buffer::from_slice(&device, &[short, long])?;
/// let lengths = Buffer::from_slice(&device, &[2_u32, 3])?;
/// let sums = Buffer::<f32>::zeroed(&device, 2)?;
/// module
///     .kernel("sum")?
///     .call()
///     .resources(&table)
///     .bind("lists", &lists)
///     .bind("lengths", &lengths)
///     .bind("sums", &sums)
///     .dispatch([2, 1, 1])?;
/// assert_eq!(sums.read()?, [3.0, 6.0]);
/// # Ok::<(), slango::Error>(())
/// ```
///
/// # Platform support
///
/// Tables need the feature `rhi` and a device for which
/// [`Device::supports_bindless`] returns `true`. With the feature `wgpu`,
/// [`ResourceTable::new`] always fails.
pub struct ResourceTable {
    device: Device,
    inner: backend::ResourceTable,
    contents: Contents,
    /// The kind and the native value of the handle of each entry.
    issued: HashSet<(EntryKind, [u8; HANDLE_SIZE])>,
    /// A clone of each entry, which keeps it alive.
    entries: Vec<Box<dyn Any>>,
    thread_bound: PhantomData<*const ()>,
}

/// The kind of an entry, because the values of handles of different kinds can
/// be equal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum EntryKind {
    Buffer,
    Texture,
    Sampler,
    Tlas,
}

/// What the checks of a call read of a table.
#[derive(Debug, Default)]
pub(crate) struct Contents {
    /// The number of the table, which no other table of the process has.
    pub(crate) id: u64,
    /// The access of shaders to each buffer, by the identity of the buffer,
    /// which stays its own while the table keeps the buffer alive.
    pub(crate) buffers: HashMap<usize, Access>,
    /// The mip levels of each entry of a texture with its handle, by the
    /// identity of the texture, because each handle that [`Texture::level`]
    /// returns has a native view of its own.
    pub(crate) textures: HashMap<usize, Vec<(Range<u32>, RawHandle)>>,
    /// The top-level acceleration structures.
    pub(crate) structures: Vec<Structure>,
}

/// What the checks of a call read of a top-level acceleration structure in a
/// table, both of which an update of it changes.
#[derive(Debug, Default)]
pub(crate) struct Structure {
    /// The updates of the bottom-level structures that it has read.
    pub(crate) updates: ReadUpdates,
    /// The flags of a ray tracing pipeline that can trace it.
    pub(crate) needs: Needs,
}

impl ResourceTable {
    /// Creates an empty table on `device`.
    ///
    /// # Examples
    ///
    /// See the example of [`ResourceTable`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of kind [`ErrorKind::Unsupported`] when
    /// [`Device::supports_bindless`] returns `false` for `device`, and of kind
    /// [`ErrorKind::Backend`] when the backend reports an error.
    pub fn new(device: &Device) -> Result<Self> {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        device.backend().check_bindless(CREATE)?;
        Ok(Self {
            device: device.clone(),
            inner: backend::ResourceTable::new(device.backend(), CREATE)?,
            contents: Contents {
                id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
                ..Contents::default()
            },
            issued: HashSet::new(),
            entries: Vec::new(),
            thread_bound: PhantomData,
        })
    }

    /// Adds a buffer that shaders only read, and returns its handle.
    ///
    /// A buffer has one access in a table, and in all tables of one call.
    ///
    /// # Examples
    ///
    /// See the example of [`ResourceTable`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of these kinds:
    ///
    /// - [`ErrorKind::InvalidArgument`] when the buffer belongs to another
    ///   device, is empty, or is an entry of the table for reading and writing.
    /// - [`ErrorKind::Backend`] when the backend reports an error, such as when
    ///   the tables of the device already hold as many buffers as
    ///   [`BindlessLimits`] allows, which the text of the error names.
    pub fn add_buffer<T: Element>(&mut self, buffer: &Buffer<T>) -> Result<BufferHandle<T>> {
        self.add_buffer_with(buffer, Access::ReadOnly)
            .map(Handle::new)
    }

    /// Adds a buffer that shaders read and write, and returns its handle.
    ///
    /// # Examples
    ///
    /// This example fills the buffer that a handle names. It needs the feature
    /// `rhi` and a GPU with bindless resources at run time, so it is compiled
    /// but not run:
    ///
    /// ```no_run
    /// use slango::{Buffer, Device, DeviceOptions, ResourceTable};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module_from_source(
    ///     "fill",
    ///     r#"
    ///         uniform DescriptorHandle<RWStructuredBuffer<uint>> output;
    ///
    ///         [shader("compute")]
    ///         [numthreads(4, 1, 1)]
    ///         void fill(uint3 id : SV_DispatchThreadID) { (*output)[id.x] = id.x; }
    ///     "#,
    /// )?;
    /// let output = Buffer::<u32>::zeroed(&device, 4)?;
    /// let mut table = ResourceTable::new(&device)?;
    /// let handle = table.add_read_write_buffer(&output)?;
    /// module
    ///     .kernel("fill")?
    ///     .call()
    ///     .resources(&table)
    ///     .handle("output", handle)
    ///     .dispatch([4, 1, 1])?;
    /// assert_eq!(output.read()?, [0, 1, 2, 3]);
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of the kinds that [`ResourceTable::add_buffer`]
    /// returns, with [`ErrorKind::InvalidArgument`] when the buffer is an entry
    /// of the table for reading only.
    pub fn add_read_write_buffer<T: Element>(
        &mut self,
        buffer: &Buffer<T>,
    ) -> Result<RwBufferHandle<T>> {
        self.add_buffer_with(buffer, Access::ReadWrite)
            .map(Handle::new)
    }

    fn add_buffer_with<T: Element>(
        &mut self,
        buffer: &Buffer<T>,
        access: Access,
    ) -> Result<RawHandle> {
        check_on_device("buffer", buffer.is_on(&self.device))?;
        if buffer.is_empty() {
            return Err(invalid("the buffer is empty".to_owned()));
        }
        let handle = self.inner.add_buffer(buffer.backend(), access)?;
        if self.keep(EntryKind::Buffer, handle, buffer) {
            self.contents.buffers.insert(buffer.identity(), access);
        }
        Ok(self.issued(handle))
    }

    /// Adds a texture that shaders sample or load from, and returns its
    /// handle.
    ///
    /// The handle names the whole texture, or one mip level for a texture that
    /// [`Texture::level`] returned. The shader then sees that level as the
    /// level 0. Adding the same level again returns the same handle.
    ///
    /// # Examples
    ///
    /// This example reads one pixel of a texture through a handle. It needs
    /// the feature `rhi` and a GPU with bindless resources at run time, so it
    /// is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Buffer, ColourFormat, Device, DeviceOptions, ResourceTable, Texture};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let module = device.load_module_from_source(
    ///     "pick",
    ///     r#"
    ///         uniform DescriptorHandle<Texture2D> image;
    ///         RWStructuredBuffer<float4> output;
    ///
    ///         [shader("compute")]
    ///         [numthreads(1, 1, 1)]
    ///         void pick() { output[0] = image.Load(int3(1, 0, 0)); }
    ///     "#,
    /// )?;
    /// let pixels = [[0, 0, 0, 255], [255, 0, 0, 255]];
    /// let image = Texture::from_pixels(&device, [2, 1], ColourFormat::Rgba8Unorm, &pixels)?;
    /// let output = Buffer::<[f32; 4]>::zeroed(&device, 1)?;
    /// let mut table = ResourceTable::new(&device)?;
    /// let handle = table.add_texture(&image)?;
    /// module
    ///     .kernel("pick")?
    ///     .call()
    ///     .resources(&table)
    ///     .handle("image", handle)
    ///     .bind("output", &output)
    ///     .dispatch([1, 1, 1])?;
    /// assert_eq!(output.read()?, [[1.0, 0.0, 0.0, 1.0]]);
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of these kinds:
    ///
    /// - [`ErrorKind::InvalidArgument`] when the texture belongs to another
    ///   device or when no shader can sample it.
    /// - [`ErrorKind::Backend`] when the backend reports an error, such as when
    ///   the tables of the device already hold as many textures as
    ///   [`BindlessLimits`] allows, which the text of the error names.
    pub fn add_texture(&mut self, texture: &Texture) -> Result<TextureHandle> {
        check_on_device("texture", texture.is_on(&self.device))?;
        let facts = texture.facts();
        if !facts.sampleable {
            return Err(invalid(format!(
                "the texture has the format {:?} and lacks the usage {}, which a shader needs to sample it",
                texture.format(),
                backend::SAMPLE_USAGE
            )));
        }
        let levels = facts.mip_levels();
        let entries = self.contents.textures.get(&facts.identity);
        if let Some((_, handle)) = entries
            .into_iter()
            .flatten()
            .find(|(entry, _)| *entry == levels)
        {
            return Ok(Handle::new(*handle));
        }
        let handle = self.inner.add_texture(texture.backend())?;
        self.keep(EntryKind::Texture, handle, texture);
        let issued = self.issued(handle);
        self.contents
            .textures
            .entry(facts.identity)
            .or_default()
            .push((levels, issued));
        Ok(Handle::new(issued))
    }

    /// Adds a sampler, and returns its handle.
    ///
    /// # Examples
    ///
    /// This example adds a sampler to a table. It needs the feature `rhi` and
    /// a GPU with bindless resources at run time, so it is compiled but not
    /// run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, ResourceTable, Sampler, SamplerOptions};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let mut table = ResourceTable::new(&device)?;
    /// let nearest = table.add_sampler(&Sampler::new(&device, &SamplerOptions::default())?)?;
    /// println!("{nearest:?}");
    /// # Ok::<(), slango::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of these kinds:
    ///
    /// - [`ErrorKind::InvalidArgument`] when the sampler belongs to another
    ///   device.
    /// - [`ErrorKind::Backend`] when the backend reports an error, such as when
    ///   the tables of the device already hold as many samplers as
    ///   [`BindlessLimits`] allows, which the text of the error names.
    pub fn add_sampler(&mut self, sampler: &Sampler) -> Result<SamplerHandle> {
        check_on_device("sampler", sampler.is_on(&self.device))?;
        let handle = self.inner.add_sampler(sampler.backend())?;
        self.keep(EntryKind::Sampler, handle, sampler);
        Ok(Handle::new(self.issued(handle)))
    }

    /// Adds a top-level acceleration structure, and returns its handle.
    ///
    /// Only kernels with ray queries and ray tracing pipelines trace rays
    /// against it. A trace of a pipeline whose code reaches resources through
    /// handles fails when the table holds a structure with geometry whose flag
    /// of [`RayTracingPipelineFlags`](crate::RayTracingPipelineFlags) the
    /// pipeline lacks, whether or not the code uses that structure.
    ///
    /// A draw whose shaders reach resources through handles
    /// cannot take a table with an acceleration structure, whether or not the
    /// shaders use it, so keep a table of its own for a draw.
    ///
    /// # Examples
    ///
    /// This example adds the structure of a scene, which the handle then
    /// names. It needs the feature `rhi` and a GPU with ray tracing at run
    /// time, so it is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{ResourceTable, Tlas, TlasHandle};
    ///
    /// fn add_scene(table: &mut ResourceTable, scene: &Tlas) -> slango::Result<TlasHandle> {
    ///     table.add_tlas(scene)
    /// }
    /// # let _ = add_scene;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] of these kinds:
    ///
    /// - [`ErrorKind::InvalidArgument`] when the structure belongs to another
    ///   device.
    /// - [`ErrorKind::Unsupported`] when no shader of the device can trace rays
    ///   against it.
    /// - [`ErrorKind::Backend`] when the backend reports an error.
    pub fn add_tlas(&mut self, tlas: &Tlas) -> Result<TlasHandle> {
        check_on_device("acceleration structure", tlas.is_on(&self.device))?;
        let handle = self.inner.add_tlas(tlas.backend())?;
        if self.keep(EntryKind::Tlas, handle, tlas) {
            self.contents.structures.push(Structure {
                updates: tlas.updates().clone(),
                needs: tlas.needs().clone(),
            });
        }
        Ok(Handle::new(self.issued(handle)))
    }

    /// Returns the device of the table.
    ///
    /// # Examples
    ///
    /// This example creates a second table beside a first one. It needs the
    /// feature `rhi` and a GPU with bindless resources at run time, so it is
    /// compiled but not run:
    ///
    /// ```no_run
    /// use slango::ResourceTable;
    ///
    /// fn another(table: &ResourceTable) -> slango::Result<ResourceTable> {
    ///     ResourceTable::new(table.device())
    /// }
    /// # let _ = another;
    /// ```
    #[must_use]
    pub fn device(&self) -> &Device {
        &self.device
    }

    /// Keeps a clone of `resource`, whose handle is `handle`, unless it is an
    /// entry already, and returns whether it is a new one.
    fn keep(
        &mut self,
        kind: EntryKind,
        handle: backend::DescriptorHandle,
        resource: &(impl Any + Clone),
    ) -> bool {
        let is_new = self.issued.insert((kind, handle.to_bytes()));
        if is_new {
            self.entries.push(Box::new(resource.clone()));
        }
        is_new
    }

    fn issued(&self, handle: backend::DescriptorHandle) -> RawHandle {
        RawHandle {
            value: handle.to_bytes(),
            issued: Some(Issued {
                table: self.contents.id,
                handle,
            }),
        }
    }

    pub(crate) fn contents(&self) -> &Contents {
        &self.contents
    }

    pub(crate) fn is_on(&self, device: &Device) -> bool {
        self.device == *device
    }

    #[cfg_attr(
        not(feature = "rhi"),
        expect(
            dead_code,
            reason = "no table exists with the backend wgpu, so it attaches none"
        )
    )]
    pub(crate) fn backend(&self) -> &backend::ResourceTable {
        &self.inner
    }
}

impl fmt::Debug for ResourceTable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResourceTable")
            .field("entries", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl Device {
    /// Returns whether shaders of the device can reach resources through the
    /// handles of a [`ResourceTable`].
    ///
    /// It is always `false` with the feature `wgpu`. With the feature `rhi`,
    /// it depends on the GPU, the driver, and the device type.
    ///
    /// # Examples
    ///
    /// This example creates a table only where the device offers it. It needs a
    /// GPU driver or a software driver at run time, so it is compiled but not
    /// run:
    ///
    /// ```no_run
    /// use slango::{Device, DeviceOptions, ResourceTable};
    ///
    /// let device = Device::new(&DeviceOptions::default())?;
    /// let table = if device.supports_bindless() {
    ///     Some(ResourceTable::new(&device)?)
    /// } else {
    ///     None
    /// };
    /// println!("{table:?}");
    /// # Ok::<(), slango::Error>(())
    /// ```
    #[must_use]
    pub fn supports_bindless(&self) -> bool {
        self.backend().supports_bindless()
    }
}

fn invalid(detail: String) -> Error {
    Error::new(ErrorKind::InvalidArgument, ADD).with_detail(detail)
}

fn check_on_device(what: &str, on_device: bool) -> Result<()> {
    if on_device {
        return Ok(());
    }
    Err(invalid(format!("the {what} belongs to another device")))
}

/// The native value of a handle with the table that issued it, or without one
/// for a handle that was read back from a buffer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RawHandle {
    value: [u8; HANDLE_SIZE],
    issued: Option<Issued>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Issued {
    /// The number of the table.
    table: u64,
    handle: backend::DescriptorHandle,
}

impl Hash for RawHandle {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.value.hash(state);
        self.issued.map(|issued| issued.table).hash(state);
    }
}

/// A handle of any kind, which [`Call::handle`](crate::Call::handle) and the
/// setters of the same name take.
///
/// Every [`Handle`] converts into it, so a program passes the handle that
/// the table returned and rarely names this type.
///
/// # Examples
///
/// This example keeps handles of different kinds in one list:
///
/// ```
/// use slango::{ResourceHandle, SamplerHandle, TextureHandle};
///
/// fn arguments(albedo: TextureHandle, linear: SamplerHandle) -> [(&'static str, ResourceHandle); 2] {
///     [("albedo", albedo.into()), ("linear", linear.into())]
/// }
/// # let _ = arguments;
/// ```
#[derive(Clone, Copy)]
pub struct ResourceHandle {
    raw: RawHandle,
    element_type: fn() -> BufferElementType,
}

impl ResourceHandle {
    /// Returns the type of the handle.
    pub(crate) fn element_type(&self) -> BufferElementType {
        (self.element_type)()
    }

    /// Returns the number of the table that issued the handle, or `None` for a
    /// handle that was read back from a buffer.
    pub(crate) fn table(&self) -> Option<u64> {
        self.raw.issued.map(|issued| issued.table)
    }

    pub(crate) fn backend(&self) -> Option<&backend::DescriptorHandle> {
        self.raw.issued.as_ref().map(|issued| &issued.handle)
    }
}

impl PartialEq for ResourceHandle {
    fn eq(&self, other: &Self) -> bool {
        self.raw == other.raw && marshal::same_type(&self.element_type(), &other.element_type())
    }
}

impl Eq for ResourceHandle {}

impl Hash for ResourceHandle {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.raw.hash(state);
    }
}

impl fmt::Debug for ResourceHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResourceHandle")
            .field("type", &self.element_type())
            .field("value", &u64::from_le_bytes(self.raw.value))
            .field("table", &self.table())
            .finish_non_exhaustive()
    }
}

mod sealed {
    use crate::marshal::HandleValueType;

    #[expect(
        unnameable_types,
        reason = "the supertrait that seals `HandleTarget` is private so that no other crate implements it"
    )]
    pub trait SealedHandleTarget {
        /// Returns what a handle of the resource is.
        fn value_type() -> HandleValueType;
    }
}

/// A resource that a [`Handle`] names: a [`Buffer`], a [`Texture`], a
/// [`Sampler`], a [`Tlas`], or [`ReadWrite`] of a buffer.
///
/// This trait is sealed, so code outside this crate cannot implement it. It is
/// used only as a generic bound, not as a trait object.
///
/// # Examples
///
/// This example stores the handles of resources of any one type in a buffer:
///
/// ```
/// use slango::{Buffer, Device, Handle, HandleTarget};
///
/// fn list<R: HandleTarget>(
///     device: &Device,
///     handles: &[Handle<R>],
/// ) -> slango::Result<Buffer<Handle<R>>> {
///     Buffer::from_slice(device, handles)
/// }
/// # let _ = list::<slango::Texture>;
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a resource that a handle names",
    label = "not the resource of a `Handle`",
    note = "the resources are `Buffer<T>` and `ReadWrite<Buffer<T>>` with an element `T` of a structured buffer, `Texture`, `Sampler`, and `Tlas`"
)]
pub trait HandleTarget: sealed::SealedHandleTarget + 'static {}

/// A resource `R` that shaders read and write, as the parameter of a
/// [`Handle`].
///
/// No value of this type exists. The type tells the handle of a buffer that
/// shaders write from the handle of one that they only read.
///
/// # Examples
///
/// The handle type of a buffer that shaders write has a shorter name too:
///
/// ```
/// use slango::{Buffer, Handle, ReadWrite, RwBufferHandle};
///
/// fn same(handle: Handle<ReadWrite<Buffer<f32>>>) -> RwBufferHandle<f32> {
///     handle
/// }
/// # let _ = same;
/// ```
#[derive(Debug)]
pub struct ReadWrite<R> {
    _never: Infallible,
    resource: PhantomData<fn() -> R>,
}

/// The handle of a resource `R` in a [`ResourceTable`], through which a shader
/// reaches the resource.
///
/// The table returns it when a program adds the resource. Each kind of
/// resource has a shorter name for its handle:
///
/// | Name | Type |
/// | --- | --- |
/// | [`BufferHandle<T>`] | `Handle<Buffer<T>>` |
/// | [`RwBufferHandle<T>`] | `Handle<ReadWrite<Buffer<T>>>` |
/// | [`TextureHandle`] | `Handle<Texture>` |
/// | [`SamplerHandle`] | `Handle<Sampler>` |
/// | [`TlasHandle`] | `Handle<Tlas>` |
///
/// A handle is plain data that a program can copy, store, and send to another
/// thread. It is an [`Element`], so a buffer or a field of a generated struct
/// holds it, and a shader reads it there. A handle remembers the table that
/// issued it, and a call checks that it has that table. A handle that
/// [`Buffer::read`] returns names no table, because the bytes on the GPU do
/// not, so it differs from the one that was written, and neither a call nor a
/// buffer takes it. Only the program writes handles into a buffer, as
/// [`Call::resources`](crate::Call::resources) describes.
///
/// # Examples
///
/// See the example of [`ResourceTable`].
pub struct Handle<R> {
    raw: RawHandle,
    resource: PhantomData<fn() -> R>,
}

/// The [`Handle`] of a [`Buffer`] of elements of the type `T` that shaders
/// only read.
///
/// [`ResourceTable::add_buffer`] returns it. It stands for a
/// `DescriptorHandle<StructuredBuffer<S>>`, where `S` is the Slang type that
/// `T` matches as the element of a bound buffer.
///
/// # Examples
///
/// See the example of [`ResourceTable`].
pub type BufferHandle<T> = Handle<Buffer<T>>;

/// The [`Handle`] of a [`Buffer`] of elements of the type `T` that shaders
/// read and write.
///
/// [`ResourceTable::add_read_write_buffer`] returns it. It stands for a
/// `DescriptorHandle<RWStructuredBuffer<S>>`, where `S` is the Slang type that
/// `T` matches as the element of a bound buffer.
///
/// # Examples
///
/// See the example of [`ResourceTable::add_read_write_buffer`].
pub type RwBufferHandle<T> = Handle<ReadWrite<Buffer<T>>>;

/// The [`Handle`] of a [`Texture`] that shaders sample or load from.
///
/// [`ResourceTable::add_texture`] returns it. It stands for a
/// `DescriptorHandle<Texture2D>`.
///
/// # Examples
///
/// See the example of [`ResourceTable::add_texture`].
pub type TextureHandle = Handle<Texture>;

/// The [`Handle`] of a [`Sampler`].
///
/// [`ResourceTable::add_sampler`] returns it. It stands for a
/// `DescriptorHandle<SamplerState>`.
///
/// # Examples
///
/// See the example of [`ResourceTable::add_sampler`].
pub type SamplerHandle = Handle<Sampler>;

/// The [`Handle`] of a [`Tlas`], against which a shader traces rays.
///
/// [`ResourceTable::add_tlas`] returns it. It stands for a
/// `DescriptorHandle<RaytracingAccelerationStructure>`.
///
/// # Examples
///
/// See the example of [`ResourceTable::add_tlas`].
pub type TlasHandle = Handle<Tlas>;

fn buffer_value_type<T: Element>(read_write: bool) -> HandleValueType {
    HandleValueType::Buffer {
        read_write,
        element: Box::new(T::element_type()),
        stride: T::STRIDE,
    }
}

impl<T: Element> sealed::SealedHandleTarget for Buffer<T> {
    fn value_type() -> HandleValueType {
        buffer_value_type::<T>(false)
    }
}

impl<T: Element> HandleTarget for Buffer<T> {}

impl<T: Element> sealed::SealedHandleTarget for ReadWrite<Buffer<T>> {
    fn value_type() -> HandleValueType {
        buffer_value_type::<T>(true)
    }
}

impl<T: Element> HandleTarget for ReadWrite<Buffer<T>> {}

impl sealed::SealedHandleTarget for Texture {
    fn value_type() -> HandleValueType {
        HandleValueType::Texture
    }
}

impl HandleTarget for Texture {}

impl sealed::SealedHandleTarget for Sampler {
    fn value_type() -> HandleValueType {
        HandleValueType::Sampler
    }
}

impl HandleTarget for Sampler {}

impl sealed::SealedHandleTarget for Tlas {
    fn value_type() -> HandleValueType {
        HandleValueType::AccelerationStructure
    }
}

impl HandleTarget for Tlas {}

impl<R> Handle<R> {
    fn new(raw: RawHandle) -> Self {
        Self {
            raw,
            resource: PhantomData,
        }
    }
}

impl<R> Clone for Handle<R> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<R> Copy for Handle<R> {}

impl<R> PartialEq for Handle<R> {
    fn eq(&self, other: &Self) -> bool {
        self.raw == other.raw
    }
}

impl<R> Eq for Handle<R> {}

impl<R> Hash for Handle<R> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.raw.hash(state);
    }
}

impl<R: HandleTarget> fmt::Debug for Handle<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct(&marshal::rust_type_name(&Self::element_type()))
            .field("value", &u64::from_le_bytes(self.raw.value))
            .field("table", &self.raw.issued.map(|issued| issued.table))
            .finish()
    }
}

impl<R: HandleTarget> SealedBufferElement for Handle<R> {
    const STRIDE: usize = HANDLE_SIZE;

    fn element_type() -> BufferElementType {
        BufferElementType::Handle(R::value_type())
    }

    fn write_bytes(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.raw.value);
    }

    fn read_bytes(bytes: &[u8]) -> Option<Self> {
        bytes.try_into().ok().map(Self::from_bytes)
    }

    fn handles(&self, base: usize, out: &mut Vec<(usize, ResourceHandle)>) {
        out.push((base, (*self).into()));
    }
}

impl<R: HandleTarget> BufferElement for Handle<R> {}

impl<R: HandleTarget> SealedElement for Handle<R> {}

impl<R: HandleTarget> Element for Handle<R> {}

impl<R: HandleTarget> From<Handle<R>> for ResourceHandle {
    fn from(handle: Handle<R>) -> Self {
        Self {
            raw: handle.raw,
            element_type: Handle::<R>::element_type,
        }
    }
}

impl<R: HandleTarget> HandleElement for Handle<R> {
    fn to_bytes(self) -> [u8; HANDLE_SIZE] {
        self.raw.value
    }

    fn from_bytes(bytes: [u8; HANDLE_SIZE]) -> Self {
        Self::new(RawHandle {
            value: bytes,
            issued: None,
        })
    }
}

#[cfg(test)]
mod tests;
