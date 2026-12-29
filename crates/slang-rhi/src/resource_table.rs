use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::mem::ManuallyDrop;
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use slang_compiler_sys::SlangResult;
use slang_rhi_sys::{
    BufferRange, DescriptorHandleAccess, DescriptorHandleType, IAccelerationStructure, IBuffer,
    ICommandEncoder, ICommandQueue, ISampler, ITexture, ITextureView, ResourceState,
};

use crate::acceleration::{AccelerationStructure, Recording, Retained};
use crate::buffer::{Buffer, BufferUsage, Region, check_region};
use crate::buffer_handles::{HandleRecord, RecordKey};
use crate::command::{CommandEncoder, record_global_barrier, wait_on_host};
use crate::device::{Device, DeviceId, DeviceType};
use crate::error::{self, Error, ErrorKind, Operation, Result, check_device, check_feature};
use crate::format::Format;
use crate::guard;
use crate::owned::Owned;
use crate::sampler::{Sampler, SamplerKind};
use crate::shader_object::{
    Pass, TextureType, check_mutable_texture, check_readable_texture, check_texture_type,
    is_format_suited,
};
use crate::texture::{Texture, TextureDimension, TextureUsage};
use crate::texture_access::Subresources;
use crate::texture_view::TextureView;

/// The largest number of samplers in the entries of resource tables on
/// Direct3D 12, half of its descriptor heap of samplers, which leaves the other
/// half to the samplers that a program binds.
const MAX_D3D12_SAMPLERS: u32 = 1024;

/// The numbers of descriptors that a device has for the entries of its
/// resource tables.
///
/// A descriptor is the record through which a shader reaches one resource.
/// The tables of a device share its descriptors. A buffer takes one
/// descriptor for each access, a read-only or a read-write one, that a table
/// of the device gave it, and every other resource takes one. The resource
/// keeps its descriptor until it is destroyed, also after the table is
/// dropped.
///
/// # Examples
///
/// This example describes a device that offers a shader up to 20000 textures:
///
/// ```no_run
/// use slang_rhi::slang_compiler::GlobalSession;
/// use slang_rhi::{BindlessLimits, Device, DeviceDesc};
///
/// let limits = BindlessLimits::new().with_textures(20_000);
/// let desc = DeviceDesc::new(GlobalSession::new()?).with_bindless_limits(limits);
/// let device = Device::new(&desc)?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct BindlessLimits {
    buffers: u32,
    textures: u32,
    samplers: u32,
    combined_texture_samplers: u32,
    acceleration_structures: u32,
}

impl Default for BindlessLimits {
    fn default() -> Self {
        Self::new()
    }
}

impl BindlessLimits {
    /// The largest sum of the five numbers that [`Device::new`] accepts.
    ///
    /// # Examples
    ///
    /// ```
    /// use slang_rhi::BindlessLimits;
    ///
    /// assert!(BindlessLimits::MAX_DESCRIPTORS >= 200_000);
    /// ```
    pub const MAX_DESCRIPTORS: u32 = 262_144;

    /// Returns the numbers that slang-rhi uses by default: 1024 buffers, 1024
    /// textures, 128 samplers, 1024 combined texture-samplers, and 128
    /// acceleration structures.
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

    /// Returns the limits with `count` descriptors of buffers, read-only and
    /// read-write ones together.
    ///
    /// # Examples
    ///
    /// See the example of [`BindlessLimits`].
    #[must_use]
    pub const fn with_buffers(self, count: u32) -> Self {
        Self {
            buffers: count,
            ..self
        }
    }

    /// Returns the limits with `count` descriptors of textures.
    ///
    /// # Examples
    ///
    /// See the example of [`BindlessLimits`].
    #[must_use]
    pub const fn with_textures(self, count: u32) -> Self {
        Self {
            textures: count,
            ..self
        }
    }

    /// Returns the limits with `count` descriptors of samplers.
    ///
    /// # Examples
    ///
    /// See the example of [`BindlessLimits`].
    #[must_use]
    pub const fn with_samplers(self, count: u32) -> Self {
        Self {
            samplers: count,
            ..self
        }
    }

    /// Returns the limits with `count` descriptors of combined
    /// texture-samplers.
    ///
    /// A [`ResourceTable`] issues no handle of a combined texture-sampler, but
    /// the device reserves these descriptors, so a program can lower their
    /// number to leave more of the limit of the driver to the other kinds.
    ///
    /// # Examples
    ///
    /// See the example of [`BindlessLimits`].
    #[must_use]
    pub const fn with_combined_texture_samplers(self, count: u32) -> Self {
        Self {
            combined_texture_samplers: count,
            ..self
        }
    }

    /// Returns the limits with `count` descriptors of acceleration structures.
    ///
    /// On Vulkan, the handle of an acceleration structure takes no descriptor,
    /// so the number does not limit the entries there.
    ///
    /// # Examples
    ///
    /// See the example of [`BindlessLimits`].
    #[must_use]
    pub const fn with_acceleration_structures(self, count: u32) -> Self {
        Self {
            acceleration_structures: count,
            ..self
        }
    }

    /// Checks that each count is from 1 to the largest one and that the sum of
    /// the counts, from which slang-rhi sizes the descriptor sets, is within
    /// what a device of the type `device_type` offers.
    pub(crate) fn check(self, device_type: DeviceType) -> Result<()> {
        let counts = [
            (self.buffers, "buffers"),
            (self.textures, "textures"),
            (self.samplers, "samplers"),
            (self.combined_texture_samplers, "combined texture-samplers"),
            (self.acceleration_structures, "acceleration structures"),
        ];
        let invalid = |detail| Err(Error::invalid(Operation::CreateDevice, detail));
        if let Some((_, what)) = counts.iter().find(|(count, _)| *count == 0) {
            return invalid(format!("the bindless limit of {what} is 0"));
        }
        let sum: u64 = counts.iter().map(|(count, _)| u64::from(*count)).sum();
        if sum > u64::from(Self::MAX_DESCRIPTORS) {
            return invalid(format!(
                "the sum {sum} of the bindless limits is larger than {}",
                Self::MAX_DESCRIPTORS
            ));
        }
        let is_d3d12 = match device_type {
            DeviceType::D3d12 => true,
            DeviceType::Default => cfg!(windows),
            DeviceType::Vulkan | DeviceType::Cuda | DeviceType::Cpu => false,
        };
        if is_d3d12 && self.samplers > MAX_D3D12_SAMPLERS {
            return invalid(format!(
                "the bindless limit of samplers is {}, and Direct3D 12 allows at most {MAX_D3D12_SAMPLERS}",
                self.samplers
            ));
        }
        Ok(())
    }

    pub(crate) fn to_raw(self) -> slang_rhi_sys::BindlessDesc {
        slang_rhi_sys::BindlessDesc {
            bufferCount: self.buffers,
            textureCount: self.textures,
            samplerCount: self.samplers,
            combinedTextureSamplerCount: self.combined_texture_samplers,
            accelerationStructureCount: self.acceleration_structures,
        }
    }

    /// Returns the kind of descriptor that an entry of the kind `kind` takes,
    /// in words, and its number.
    fn of(self, kind: DescriptorHandleKind) -> (&'static str, u32) {
        match kind {
            DescriptorHandleKind::Buffer | DescriptorHandleKind::ReadWriteBuffer => {
                ("buffer", self.buffers)
            }
            DescriptorHandleKind::Texture | DescriptorHandleKind::ReadWriteTexture => {
                ("texture", self.textures)
            }
            DescriptorHandleKind::Sampler => ("sampler", self.samplers),
            DescriptorHandleKind::AccelerationStructure => {
                ("acceleration structure", self.acceleration_structures)
            }
        }
    }
}

/// The kind of resource that a [`DescriptorHandle`] names.
///
/// # Examples
///
/// See the example of [`DescriptorHandle`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DescriptorHandleKind {
    /// A buffer that a shader reads, such as a
    /// `DescriptorHandle<StructuredBuffer<float>>`.
    Buffer,
    /// A buffer that a shader reads and writes, such as a
    /// `DescriptorHandle<RWStructuredBuffer<float>>`.
    ReadWriteBuffer,
    /// A texture that a shader reads, such as a
    /// `DescriptorHandle<Texture2D<float4>>`.
    Texture,
    /// A texture that a shader reads and writes, such as a
    /// `DescriptorHandle<RWTexture2D<float4>>`.
    /// [`ResourceTable::add_read_write_texture_view`] returns its handle.
    ReadWriteTexture,
    /// A sampler, a `DescriptorHandle<SamplerState>`.
    Sampler,
    /// A top-level acceleration structure, a
    /// `DescriptorHandle<RaytracingAccelerationStructure>`.
    AccelerationStructure,
}

impl DescriptorHandleKind {
    /// Returns the kind in words that name a resource.
    fn words(self) -> &'static str {
        match self {
            Self::Buffer => "a read-only buffer",
            Self::ReadWriteBuffer => "a read-write buffer",
            Self::Texture => "a read-only texture",
            Self::ReadWriteTexture => "a read-write texture",
            Self::Sampler => "a sampler",
            Self::AccelerationStructure => "an acceleration structure",
        }
    }
}

/// The value through which a shader reaches one entry of a
/// [`ResourceTable`], which Slang calls a `DescriptorHandle<T>`.
///
/// Only a method of [`ResourceTable`] that adds an entry returns a handle.
/// The handle is a plain value and keeps nothing alive. It is of use for as
/// long as its table is attached to the command encoder of the pass that
/// reads it.
///
/// # Examples
///
/// This example gathers the bytes of the handles of many textures for a
/// buffer from which a shader picks one of them:
///
/// ```
/// use slang_rhi::{DescriptorHandleKind, ResourceTable, Texture};
///
/// fn handles(table: &mut ResourceTable, textures: &[Texture]) -> slang_rhi::Result<Vec<u8>> {
///     let mut bytes = Vec::new();
///     for texture in textures {
///         let handle = table.add_texture(texture)?;
///         assert_eq!(handle.kind(), DescriptorHandleKind::Texture);
///         bytes.extend(handle.to_bytes());
///     }
///     Ok(bytes)
/// }
/// # let _ = handles;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DescriptorHandle {
    kind: DescriptorHandleKind,
    value: u64,
    table: TableId,
    /// The position of the entry in its table.
    index: usize,
    /// What the texture is, for a handle of a texture.
    texture: Option<Texels>,
    device: DeviceId,
}

/// The number of a resource table, which no other table of the process has, not
/// even after the table is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct TableId(u64);

impl TableId {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

impl DescriptorHandle {
    /// Returns the number of the table and the position of the entry in it.
    pub(crate) fn entry(&self) -> (TableId, usize) {
        (self.table, self.index)
    }

    /// Returns whether a table of the device `device` issued the handle.
    pub(crate) fn belongs_to(&self, device: DeviceId) -> bool {
        self.device == device
    }

    /// Returns the kind of resource that the handle names.
    ///
    /// # Examples
    ///
    /// See the example of [`DescriptorHandle`].
    #[must_use]
    pub fn kind(&self) -> DescriptorHandleKind {
        self.kind
    }

    /// Returns the 8 bytes that a shader reads as a `DescriptorHandle<T>`, for
    /// the contents of a buffer.
    ///
    /// A shader can read a handle only from a buffer whose handles the crate
    /// knows, so write the bytes with
    /// [`Device::create_buffer_with_handles`] or
    /// [`CommandEncoder::upload_buffer_with_handles`].
    ///
    /// # Examples
    ///
    /// See the example of [`DescriptorHandle`].
    #[must_use]
    #[expect(
        clippy::wrong_self_convention,
        reason = "a reference lets a program map the handles of a slice with this method"
    )]
    pub fn to_bytes(&self) -> [u8; 8] {
        self.value.to_le_bytes()
    }

    pub(crate) fn to_raw(self) -> slang_rhi_sys::DescriptorHandle {
        let r#type = match self.kind {
            DescriptorHandleKind::Buffer => DescriptorHandleType::Buffer,
            DescriptorHandleKind::ReadWriteBuffer => DescriptorHandleType::RWBuffer,
            DescriptorHandleKind::Texture => DescriptorHandleType::Texture,
            DescriptorHandleKind::ReadWriteTexture => DescriptorHandleType::RWTexture,
            DescriptorHandleKind::Sampler => DescriptorHandleType::Sampler,
            DescriptorHandleKind::AccelerationStructure => {
                DescriptorHandleType::AccelerationStructure
            }
        };
        slang_rhi_sys::DescriptorHandle {
            r#type,
            value: self.value,
        }
    }

    /// Checks that a parameter of the type `declared`, which an error of
    /// `operation` calls `name`, takes the handle.
    pub(crate) fn check_type(
        &self,
        declared: HandleType,
        name: impl fmt::Display,
        operation: Operation,
    ) -> Result<()> {
        let HandleType::Resource { kind, texture } = declared else {
            return Err(Error::invalid(
                operation,
                format!(
                    "the parameter {name} is a DescriptorHandle of a type that no resource table holds"
                ),
            ));
        };
        if kind != self.kind {
            return Err(Error::invalid(
                operation,
                format!(
                    "the parameter {name} takes the handle of {}, and the handle is one of {}",
                    kind.words(),
                    self.kind.words()
                ),
            ));
        }
        match (texture, self.texture) {
            (Some(declared), Some(texels)) => texels.check(declared, name, operation),
            _ => Ok(()),
        }
    }
}

/// The shape and the format of the texture of a handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Texels {
    dimension: TextureDimension,
    format: Format,
}

impl Texels {
    fn of(texture: &Texture) -> Self {
        Self {
            dimension: texture.dimension(),
            format: texture.format(),
        }
    }

    /// Checks that a texture of the type `declared`, which an error of
    /// `operation` calls the parameter `name`, has the shape, the kind of
    /// elements, and the format of this one, if it gives one.
    fn check(
        self,
        declared: TextureType,
        name: impl fmt::Display,
        operation: Operation,
    ) -> Result<()> {
        check_texture_type(
            declared,
            (self.dimension, self.format),
            &format_args!("the parameter {name} takes the handle of a texture"),
            operation,
        )?;
        if is_format_suited(declared.declared, self.format) {
            Ok(())
        } else {
            Err(Error::invalid(
                operation,
                format!(
                    "the type of the parameter {name} gives its texture another format than the format {:?} of the handle",
                    self.format
                ),
            ))
        }
    }
}

/// The type of a parameter that is a `DescriptorHandle<T>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HandleType {
    /// A `T` whose handles a table issues, with what the texture is for a
    /// texture.
    Resource {
        kind: DescriptorHandleKind,
        texture: Option<TextureType>,
    },
    /// Any other `T`, such as a comparison sampler.
    Other,
}

/// How the shaders use an entry that is a buffer or a texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Access {
    ReadOnly,
    ReadWrite,
}

impl Access {
    fn state(self) -> ResourceState {
        match self {
            Self::ReadOnly => ResourceState::ShaderResource,
            Self::ReadWrite => ResourceState::UnorderedAccess,
        }
    }

    fn to_raw(self) -> DescriptorHandleAccess {
        match self {
            Self::ReadOnly => DescriptorHandleAccess::Read,
            Self::ReadWrite => DescriptorHandleAccess::ReadWrite,
        }
    }

    fn buffer_kind(self) -> DescriptorHandleKind {
        match self {
            Self::ReadOnly => DescriptorHandleKind::Buffer,
            Self::ReadWrite => DescriptorHandleKind::ReadWriteBuffer,
        }
    }

    fn texture_kind(self) -> DescriptorHandleKind {
        match self {
            Self::ReadOnly => DescriptorHandleKind::Texture,
            Self::ReadWrite => DescriptorHandleKind::ReadWriteTexture,
        }
    }

    fn other(self) -> Self {
        match self {
            Self::ReadOnly => Self::ReadWrite,
            Self::ReadWrite => Self::ReadOnly,
        }
    }

    fn words(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::ReadWrite => "read-write",
        }
    }
}

/// The resource of an entry with a counted reference to it.
#[derive(Clone, Debug)]
enum Resource {
    /// A buffer with what the crate knows about the handles in it.
    Buffer(Owned<IBuffer>, Access, HandleRecord),
    /// A texture with the subresources that the entry covers, and the view
    /// that names them unless the entry is the whole texture.
    Texture {
        texture: Owned<ITexture>,
        view: Option<Owned<ITextureView>>,
        range: Subresources,
        access: Access,
    },
    Sampler(#[expect(dead_code, reason = "the reference keeps the sampler alive")] Owned<ISampler>),
    AccelerationStructure(Retained),
}

/// The address of the interface that names an entry, which stays the only one
/// at that address for as long as the entry holds its reference.
type Address = usize;

fn address_of<T>(interface: NonNull<T>) -> Address {
    interface.as_ptr().addr()
}

/// The entries of a table.
#[derive(Clone, Debug, Default)]
struct Contents {
    entries: Vec<(DescriptorHandle, Resource)>,
    /// The position in `entries` of each entry.
    positions: HashMap<(Address, DescriptorHandleKind), usize>,
    /// The subresources of each texture that the entries cover.
    textures: HashMap<Address, Covered>,
    /// The positions in `entries` of the buffers and textures that shaders
    /// write.
    read_write: Vec<usize>,
    /// The records of the handles in the buffers that shaders write.
    written: HashSet<RecordKey>,
    /// The positions in `entries` of the acceleration structures.
    structures: Vec<usize>,
}

/// The subresources of one texture that the entries of a table cover.
#[derive(Clone, Debug, Default)]
struct Covered {
    read_only: Vec<Subresources>,
    read_write: Vec<Subresources>,
}

impl Covered {
    fn of(&self, access: Access) -> &[Subresources] {
        match access {
            Access::ReadOnly => &self.read_only,
            Access::ReadWrite => &self.read_write,
        }
    }

    fn of_mut(&mut self, access: Access) -> &mut Vec<Subresources> {
        match access {
            Access::ReadOnly => &mut self.read_only,
            Access::ReadWrite => &mut self.read_write,
        }
    }
}

impl Contents {
    fn find(&self, address: Address, kind: DescriptorHandleKind) -> Option<DescriptorHandle> {
        let position = self.positions.get(&(address, kind))?;
        self.entries.get(*position).map(|(handle, _)| *handle)
    }

    fn buffer_access(&self, buffer: NonNull<IBuffer>) -> Option<Access> {
        [Access::ReadOnly, Access::ReadWrite]
            .into_iter()
            .find(|access| {
                self.find(address_of(buffer), access.buffer_kind())
                    .is_some()
            })
    }

    /// Returns the first subresource of `range` that an entry covers in
    /// another way than `access`, or in any way without one, with the access of
    /// that entry.
    fn texture_conflict(
        &self,
        texture: NonNull<ITexture>,
        range: Subresources,
        access: Option<Access>,
    ) -> Option<((u32, u32), Access)> {
        let covered = self.textures.get(&address_of(texture))?;
        [Access::ReadOnly, Access::ReadWrite]
            .into_iter()
            .filter(|entry| access != Some(*entry))
            .find_map(|entry| {
                covered
                    .of(entry)
                    .iter()
                    .find_map(|covered| Some((covered.shared(range)?, entry)))
            })
    }

    fn resources_at(&self, positions: &[usize]) -> impl Iterator<Item = &Resource> {
        positions
            .iter()
            .filter_map(|position| self.entries.get(*position))
            .map(|(_, resource)| resource)
    }

    /// Returns the buffers and the textures that shaders write.
    fn writable(&self) -> impl Iterator<Item = &Resource> {
        self.resources_at(&self.read_write)
    }

    fn structures(&self) -> impl Iterator<Item = &Retained> {
        self.resources_at(&self.structures)
            .filter_map(|resource| match resource {
                Resource::AccelerationStructure(structure) => Some(structure),
                Resource::Buffer(..) | Resource::Texture { .. } | Resource::Sampler(_) => None,
            })
    }

    fn push(&mut self, handle: DescriptorHandle, resource: Resource) {
        let position = self.entries.len();
        match &resource {
            Resource::Buffer(_, Access::ReadWrite, handles) => {
                self.read_write.push(position);
                self.written.insert(handles.key());
            }
            Resource::Texture {
                texture,
                range,
                access,
                ..
            } => {
                self.textures
                    .entry(address_of(texture.as_non_null()))
                    .or_default()
                    .of_mut(*access)
                    .push(*range);
                if *access == Access::ReadWrite {
                    self.read_write.push(position);
                }
            }
            Resource::AccelerationStructure(_) => self.structures.push(position),
            Resource::Buffer(_, Access::ReadOnly, _) | Resource::Sampler(_) => {}
        }
        self.entries.push((handle, resource));
    }
}

/// A table of the resources that the shaders of a program reach through
/// handles, which Slang calls bindless resources.
///
/// A shader reaches such a resource by a value of the type
/// `DescriptorHandle<T>` instead of a parameter that a program binds, so one
/// dispatch or draw can choose among thousands of textures or buffers. The
/// value can lie in a buffer, such as in the record of a material, or in a
/// parameter that
/// [`ShaderObject::set_descriptor_handle`](crate::ShaderObject::set_descriptor_handle)
/// sets.
///
/// Each method that adds a resource returns its [`DescriptorHandle`]. The
/// table keeps its resources alive, and no method takes one out again.
/// Adding a resource twice with the same access returns the same handle.
/// [`CommandEncoder::attach_resource_table`] makes the entries available to
/// the passes of a command encoder.
///
/// The numbers of the entries of all tables of a device have limits, which
/// [`DeviceDesc::with_bindless_limits`](crate::DeviceDesc::with_bindless_limits)
/// sets.
///
/// # Examples
///
/// This example runs a kernel that sums the first value of each of several
/// buffers, whose handles lie in a buffer. The kernel reads
/// `StructuredBuffer<DescriptorHandle<StructuredBuffer<float>>> handles` with
/// `handles[i][0]`:
///
/// ```
/// use slang_rhi::{Buffer, BufferDesc, BufferUsage, CommandQueue, ComputePipeline, Device};
///
/// fn sum(
///     device: &Device,
///     queue: &CommandQueue,
///     pipeline: &ComputePipeline,
///     inputs: &[Buffer],
///     total: &Buffer,
/// ) -> slang_rhi::Result<()> {
///     let mut table = device.create_resource_table()?;
///     let mut bytes = Vec::new();
///     let mut written = Vec::new();
///     for (offset, input) in (0..).step_by(8).zip(inputs) {
///         let handle = table.add_buffer(input)?;
///         bytes.extend(handle.to_bytes());
///         written.push((offset, handle));
///     }
///     let desc = BufferDesc::new(8 * inputs.len() as u64, BufferUsage::SHADER_RESOURCE)
///         .with_element_size(8);
///     let handles = device.create_buffer_with_handles(&desc, &bytes, 8, &written)?;
///
///     let mut encoder = queue.create_command_encoder()?;
///     encoder.attach_resource_table(&table)?;
///     encoder.compute_pass(|pass| {
///         pass.bind_pipeline(pipeline, |root| {
///             root.set_buffer(root.offset_of("handles")?, &handles)?;
///             root.set_buffer(root.offset_of("total")?, total)
///         })?;
///         pass.dispatch([1, 1, 1])
///     })?;
///     queue.submit([encoder.finish()?])
/// }
/// # let _ = sum;
/// ```
///
/// A table cannot move to another thread, so this example does not compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::ResourceTable>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::ResourceTable>();
/// ```
#[derive(Debug)]
pub struct ResourceTable {
    table: Table,
    device: Device,
}

impl Device {
    /// Creates a resource table without entries.
    ///
    /// # Examples
    ///
    /// See the example of [`ResourceTable`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) when
    /// [`DeviceInfo::bindless`](crate::DeviceInfo::bindless) is false.
    pub fn create_resource_table(&self) -> Result<ResourceTable> {
        check_feature(
            self.info().bindless(),
            "Bindless",
            Operation::CreateResourceTable,
        )?;
        Ok(ResourceTable {
            table: Table::new((self.id(), TableId::next()), self.bindless_limits()),
            device: self.clone(),
        })
    }
}

impl ResourceTable {
    /// Adds a buffer that shaders read, and returns its handle, for a
    /// `DescriptorHandle<StructuredBuffer<T>>` or a
    /// `DescriptorHandle<ByteAddressBuffer>`.
    ///
    /// The handle covers the whole buffer.
    ///
    /// # Examples
    ///
    /// See the example of [`ResourceTable`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// the buffer belongs to another device, lacks the usage
    /// [`BufferUsage::SHADER_RESOURCE`], or is a read-write entry of the table.
    /// Returns an error of kind
    /// [`ErrorKind::OutOfMemory`](crate::ErrorKind::OutOfMemory) when the
    /// device has no descriptor of a buffer left, and an error that
    /// classifies the result code of slang-rhi when it fails otherwise.
    pub fn add_buffer(&mut self, buffer: &Buffer) -> Result<DescriptorHandle> {
        self.add_buffer_as(buffer, Access::ReadOnly, BufferUsage::SHADER_RESOURCE)
    }

    /// Adds a buffer that shaders read and write, and returns its handle, for
    /// a `DescriptorHandle<RWStructuredBuffer<T>>` or a
    /// `DescriptorHandle<RWByteAddressBuffer>`.
    ///
    /// The handle covers the whole buffer.
    ///
    /// # Examples
    ///
    /// This example adds a buffer in which the shaders of several passes
    /// count, and prints the bytes of its handle:
    ///
    /// ```
    /// use slang_rhi::{Buffer, ResourceTable};
    ///
    /// fn add_counters(table: &mut ResourceTable, counters: &Buffer) -> slang_rhi::Result<()> {
    ///     let handle = table.add_read_write_buffer(counters)?;
    ///     println!("{:?}", handle.to_bytes());
    ///     Ok(())
    /// }
    /// # let _ = add_counters;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// the buffer belongs to another device, lacks the usage
    /// [`BufferUsage::UNORDERED_ACCESS`], or is a read-only entry of the
    /// table. Returns an error of kind
    /// [`ErrorKind::OutOfMemory`](crate::ErrorKind::OutOfMemory) when the
    /// device has no descriptor of a buffer left, and an error that
    /// classifies the result code of slang-rhi when it fails otherwise.
    pub fn add_read_write_buffer(&mut self, buffer: &Buffer) -> Result<DescriptorHandle> {
        self.add_buffer_as(buffer, Access::ReadWrite, BufferUsage::UNORDERED_ACCESS)
    }

    fn add_buffer_as(
        &mut self,
        buffer: &Buffer,
        access: Access,
        usage: BufferUsage,
    ) -> Result<DescriptorHandle> {
        let operation = Operation::GetDescriptorHandle;
        check_region(
            &Region::of(buffer),
            self.device.as_non_null(),
            usage,
            "the buffer",
            operation,
        )?;
        let raw = buffer.as_non_null();
        self.table
            .add_buffer((buffer.owned(), buffer.handles()), access, |out| {
                let range = BufferRange {
                    offset: 0,
                    size: u64::MAX,
                };
                guard::call("IBuffer::getDescriptorHandle", || {
                    // SAFETY: `raw` is live while `buffer` lives and belongs to a
                    // device that offers bindless resources, because only such a
                    // device creates a table. `range` is a live range that names
                    // the whole buffer, no format makes the descriptor one of an
                    // untyped buffer, for which the buffer has the use by the
                    // check above, and `out` is a live out-pointer.
                    unsafe {
                        IBuffer::getDescriptorHandle(
                            raw.as_ptr(),
                            access.to_raw(),
                            slang_rhi_sys::Format::Undefined,
                            &raw const range,
                            out,
                        )
                    }
                })
            })
    }

    /// Adds a texture that shaders read, and returns its handle, for a
    /// `DescriptorHandle<T>` whose `T` is the type of a read-only parameter
    /// that takes the texture, such as a `Texture2D` or a `TextureCube`.
    ///
    /// The handle covers every mip level and every layer of the texture.
    ///
    /// Behind a handle, a type with integer elements, such as a
    /// `Texture2D<uint4>`, takes a texture of any integer format of the same
    /// sign. A parameter of that type to which
    /// [`ShaderObject::set_texture`](crate::ShaderObject::set_texture) binds the
    /// texture itself takes only the format of its elements.
    ///
    /// # Examples
    ///
    /// See the example of [`DescriptorHandle`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// the texture belongs to another device or lacks the usage
    /// [`TextureUsage::SHADER_RESOURCE`]. Returns an error of kind
    /// [`ErrorKind::OutOfMemory`](crate::ErrorKind::OutOfMemory) when the
    /// device has no descriptor of a texture left, and an error that
    /// classifies the result code of slang-rhi when it fails otherwise.
    pub fn add_texture(&mut self, texture: &Texture) -> Result<DescriptorHandle> {
        self.add_view_as((texture, None), Access::ReadOnly)
    }

    /// Adds the mip levels and the layers of a texture that `view` covers,
    /// which shaders read, and returns its handle, for a `DescriptorHandle<T>`
    /// whose `T` is the type of a read-only parameter that takes the view, such
    /// as a `Texture2D`.
    ///
    /// A shader counts the mip levels and the layers from the first ones of the
    /// view. The formats that suit a shader are those of
    /// [`ResourceTable::add_texture`].
    ///
    /// The device keeps every view that a submitted command buffer had as an
    /// entry, with its texture and its descriptor, until
    /// [`CommandQueue::wait_on_host`](crate::CommandQueue::wait_on_host)
    /// succeeds. So a program that adds new views again and again and never
    /// waits runs out of descriptors.
    ///
    /// # Examples
    ///
    /// This example adds each mip level of a texture as an entry of its own:
    ///
    /// ```
    /// use slang_rhi::{DescriptorHandle, ResourceTable, Texture, TextureViewDesc};
    ///
    /// fn add_levels(
    ///     table: &mut ResourceTable,
    ///     texture: &Texture,
    /// ) -> slang_rhi::Result<Vec<DescriptorHandle>> {
    ///     (0..texture.mip_count())
    ///         .map(|mip| {
    ///             let view = texture.view(&TextureViewDesc::new().with_mips(mip..mip + 1))?;
    ///             table.add_texture_view(&view)
    ///         })
    ///         .collect()
    /// }
    /// # let _ = add_levels;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the errors of [`ResourceTable::add_texture`] for the texture of
    /// the view.
    pub fn add_texture_view(&mut self, view: &TextureView) -> Result<DescriptorHandle> {
        self.add_view_as((view.texture(), Some(view)), Access::ReadOnly)
    }

    /// Adds the mip level and the layers of a texture that `view` covers, which
    /// shaders read and write, and returns its handle, for a
    /// `DescriptorHandle<T>` whose `T` is the type of a read-write parameter
    /// that takes the view, such as an `RWTexture2D`.
    ///
    /// The device keeps a submitted view as [`ResourceTable::add_texture_view`]
    /// describes.
    ///
    /// The attribute `[format(...)]` has no effect on the texture inside a
    /// `DescriptorHandle`, so the shader needs what a read-write parameter
    /// without it needs of the device, and an integer format needs no match, as
    /// for [`ResourceTable::add_texture`]. Elements that are `unorm` or `snorm`
    /// give the texture a format, and so does an argument of its type, such as
    /// the 2 of `RWTexture2D<float4, 0, 2>`.
    /// [`ShaderObject::set_descriptor_handle`](crate::ShaderObject::set_descriptor_handle)
    /// and the bind of a buffer with handles refuse a texture of another format
    /// than that, also for a texture of integers that shaders only read.
    ///
    /// # Examples
    ///
    /// This example adds the second mip level of a texture, which a kernel
    /// computes from the first one:
    ///
    /// ```
    /// use slang_rhi::{DescriptorHandle, ResourceTable, Texture, TextureViewDesc};
    ///
    /// fn add_levels(
    ///     table: &mut ResourceTable,
    ///     texture: &Texture,
    /// ) -> slang_rhi::Result<[DescriptorHandle; 2]> {
    ///     let source = texture.view(&TextureViewDesc::new().with_mips(0..1))?;
    ///     let target = texture.view(&TextureViewDesc::new().with_mips(1..2))?;
    ///     Ok([
    ///         table.add_texture_view(&source)?,
    ///         table.add_read_write_texture_view(&target)?,
    ///     ])
    /// }
    /// # let _ = add_levels;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// the texture of the view belongs to another device, lacks the usage
    /// [`TextureUsage::UNORDERED_ACCESS`], or is a cube or an array of cubes,
    /// or when the view covers several mip levels. Returns an error of kind
    /// [`ErrorKind::OutOfMemory`](crate::ErrorKind::OutOfMemory) when the
    /// device has no descriptor of a read-write texture left, and an error that
    /// classifies the result code of slang-rhi when it fails otherwise.
    pub fn add_read_write_texture_view(&mut self, view: &TextureView) -> Result<DescriptorHandle> {
        self.add_view_as((view.texture(), Some(view)), Access::ReadWrite)
    }

    /// Adds `view`, or all of `texture` without one, as an entry with `access`.
    fn add_view_as(
        &mut self,
        (texture, view): (&Texture, Option<&TextureView>),
        access: Access,
    ) -> Result<DescriptorHandle> {
        check_device(
            texture.device_ptr(),
            self.device.as_non_null(),
            "the texture",
            Operation::GetDescriptorHandle,
        )?;
        let range = view.map_or_else(|| texture.subresources(), TextureView::subresources);
        check_texture(texture.usage(), texture.dimension(), range, access)?;
        let raw = view.map_or_else(|| texture.default_view(), TextureView::as_non_null);
        self.table.add_texture(
            (texture.owned(), view.map(TextureView::owned)),
            Texels::of(texture),
            (range, access),
            |out| {
                guard::call("ITextureView::getDescriptorHandle", || {
                    // SAFETY: the view is live while `texture` and `view` live
                    // and belongs to a device that offers bindless resources,
                    // because only such a device creates a table. The texture
                    // has the use that `access` needs by the check above, and
                    // `out` is a live out-pointer.
                    unsafe { ITextureView::getDescriptorHandle(raw.as_ptr(), access.to_raw(), out) }
                })
            },
        )
    }

    /// Adds a sampler that does not compare, and returns its handle, for a
    /// `DescriptorHandle<SamplerState>`.
    ///
    /// # Examples
    ///
    /// This example adds the one sampler through which the shaders read every
    /// texture of the table:
    ///
    /// ```
    /// use slang_rhi::{DescriptorHandle, Device, ResourceTable, SamplerDesc};
    ///
    /// fn add_sampler(
    ///     device: &Device,
    ///     table: &mut ResourceTable,
    /// ) -> slang_rhi::Result<DescriptorHandle> {
    ///     table.add_sampler(&device.create_sampler(&SamplerDesc::new())?)
    /// }
    /// # let _ = add_sampler;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// the sampler belongs to another device or is a comparison sampler. Returns
    /// an error of kind
    /// [`ErrorKind::OutOfMemory`](crate::ErrorKind::OutOfMemory) when the
    /// device has no descriptor of a sampler left, and an error that
    /// classifies the result code of slang-rhi when it fails otherwise.
    pub fn add_sampler(&mut self, sampler: &Sampler) -> Result<DescriptorHandle> {
        check_device(
            sampler.device_ptr(),
            self.device.as_non_null(),
            "the sampler",
            Operation::GetDescriptorHandle,
        )?;
        check_sampler(sampler.kind())?;
        let raw = sampler.as_non_null();
        self.table.add(
            (address_of(raw), DescriptorHandleKind::Sampler),
            None,
            || Resource::Sampler(sampler.owned()),
            |out| {
                guard::call("ISampler::getDescriptorHandle", || {
                    // SAFETY: `raw` is live while `sampler` lives and belongs
                    // to a device that offers bindless resources, because
                    // only such a device creates a table, and `out` is a live
                    // out-pointer.
                    unsafe { ISampler::getDescriptorHandle(raw.as_ptr(), out) }
                })
            },
        )
    }

    /// Adds a top-level acceleration structure, and returns its handle, for a
    /// `DescriptorHandle<RaytracingAccelerationStructure>`.
    ///
    /// The bytes of the handle are the device address of the structure on
    /// Vulkan, where Slang compiles such a handle to an address, and the index
    /// of a descriptor on Direct3D 12. The handle that slang-rhi gives on Vulkan
    /// is the index of a descriptor, which is no value for such a shader.
    ///
    /// The structure must be built by a submitted command buffer. A later
    /// build of the same structure keeps its handle, but a pass cannot follow
    /// that build in the same command encoder while the table is attached.
    ///
    /// A ray tracing pipeline that reaches resources through handles counts as
    /// one that traces every structure of the attached tables, so it needs each
    /// flag that the contents of one of them need, as
    /// [`RayTracingPipelineFlags`](crate::RayTracingPipelineFlags) describes.
    ///
    /// # Examples
    ///
    /// This example adds the scene that a closest-hit shader traces shadow
    /// rays into:
    ///
    /// ```
    /// use slang_rhi::{AccelerationStructure, DescriptorHandle, ResourceTable};
    ///
    /// fn add_scene(
    ///     table: &mut ResourceTable,
    ///     scene: &AccelerationStructure,
    /// ) -> slang_rhi::Result<DescriptorHandle> {
    ///     table.add_acceleration_structure(scene)
    /// }
    /// # let _ = add_scene;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) when the
    /// device offers neither ray tracing pipelines nor ray queries, because
    /// none of its shaders can trace the structure, or when slang-rhi has no
    /// device address of the structure on Vulkan. Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// the structure belongs to another device, is not a top-level one, or is
    /// not built by a submitted command buffer. Returns an error of kind
    /// [`ErrorKind::OutOfMemory`](crate::ErrorKind::OutOfMemory) when the
    /// device has no descriptor of an acceleration structure left, and an
    /// error that classifies the result code of slang-rhi when it fails
    /// otherwise.
    pub fn add_acceleration_structure(
        &mut self,
        structure: &AccelerationStructure,
    ) -> Result<DescriptorHandle> {
        let operation = Operation::GetDescriptorHandle;
        let info = self.device.info();
        check_feature(
            info.ray_tracing() || info.ray_queries(),
            "RayTracing or RayQuery",
            operation,
        )?;
        structure.check_entry(self.device.as_non_null())?;
        let raw = structure.as_non_null();
        let key = (address_of(raw), DescriptorHandleKind::AccelerationStructure);
        let entry = || Resource::AccelerationStructure(structure.retained());
        if info.device_type() == DeviceType::Vulkan {
            let address = guard::call("IAccelerationStructure::getDeviceAddress", || {
                // SAFETY: `raw` is live while `structure` lives.
                unsafe { IAccelerationStructure::getDeviceAddress(raw.as_ptr()) }
            });
            if address == 0 {
                return Err(Error::unsupported(
                    operation,
                    "slang-rhi has no device address of the acceleration structure",
                ));
            }
            return self.table.add(key, None, entry, |out| {
                out.value = address;
                SlangResult::SLANG_OK
            });
        }
        self.table.add(key, None, entry, |out| {
            guard::call("IAccelerationStructure::getDescriptorHandle", || {
                // SAFETY: `raw` is live while `structure` lives and belongs to
                // a device that offers bindless resources, because only such a
                // device creates a table, and `out` is a live out-pointer.
                unsafe { IAccelerationStructure::getDescriptorHandle(raw.as_ptr(), out) }
            })
        })
    }
}

/// Checks that a sampler of the kind `kind` can be an entry.
fn check_sampler(kind: SamplerKind) -> Result<()> {
    if kind.compares {
        Err(Error::invalid(
            Operation::GetDescriptorHandle,
            "the sampler compares, and this crate offers no handle of a comparison sampler",
        ))
    } else {
        Ok(())
    }
}

/// Checks that a texture with the uses `usage` and the shape `dimension` can be
/// an entry with `access` that covers `range`.
fn check_texture(
    usage: TextureUsage,
    dimension: TextureDimension,
    range: Subresources,
    access: Access,
) -> Result<()> {
    let operation = Operation::GetDescriptorHandle;
    match access {
        Access::ReadWrite => check_mutable_texture(usage, dimension, range, operation),
        Access::ReadOnly => check_readable_texture(usage, operation),
    }
}

/// The entries of a [`ResourceTable`] with what identifies them.
#[derive(Debug)]
struct Table {
    id: TableId,
    device: DeviceId,
    limits: BindlessLimits,
    contents: Rc<Contents>,
}

impl Table {
    fn new((device, id): (DeviceId, TableId), limits: BindlessLimits) -> Self {
        Self {
            id,
            device,
            limits,
            contents: Rc::default(),
        }
    }

    fn add_buffer(
        &mut self,
        (buffer, handles): (Owned<IBuffer>, &HandleRecord),
        access: Access,
        issue: impl FnOnce(&mut slang_rhi_sys::DescriptorHandle) -> slang_rhi_sys::Result,
    ) -> Result<DescriptorHandle> {
        let address = address_of(buffer.as_non_null());
        let other = access.other();
        if self.contents.find(address, other.buffer_kind()).is_some() {
            return Err(Error::invalid(
                Operation::GetDescriptorHandle,
                format!(
                    "the buffer is a {} entry of the table, and one pass cannot use it both ways",
                    other.words()
                ),
            ));
        }
        self.add(
            (address, access.buffer_kind()),
            None,
            || Resource::Buffer(buffer, access, handles.clone()),
            issue,
        )
    }

    /// Adds `range` of `texture`, which `view` names unless it is the whole
    /// texture.
    fn add_texture(
        &mut self,
        (texture, view): (Owned<ITexture>, Option<Owned<ITextureView>>),
        texels: Texels,
        (range, access): (Subresources, Access),
        issue: impl FnOnce(&mut slang_rhi_sys::DescriptorHandle) -> slang_rhi_sys::Result,
    ) -> Result<DescriptorHandle> {
        let key = view.as_ref().map_or_else(
            || address_of(texture.as_non_null()),
            |view| address_of(view.as_non_null()),
        );
        self.add(
            (key, access.texture_kind()),
            Some(texels),
            || Resource::Texture {
                texture,
                view,
                range,
                access,
            },
            issue,
        )
    }

    /// Returns the handle of the entry of `key`, or adds the entry with the
    /// handle that `issue` writes and the resource that `resource` returns.
    fn add(
        &mut self,
        key: (Address, DescriptorHandleKind),
        texture: Option<Texels>,
        resource: impl FnOnce() -> Resource,
        issue: impl FnOnce(&mut slang_rhi_sys::DescriptorHandle) -> slang_rhi_sys::Result,
    ) -> Result<DescriptorHandle> {
        let (address, kind) = key;
        if let Some(handle) = self.contents.find(address, kind) {
            return Ok(handle);
        }
        let mut raw = slang_rhi_sys::DescriptorHandle::default();
        let result = issue(&mut raw);
        error::check(Operation::GetDescriptorHandle, result, None)
            .map_err(|error| self.explain(error, kind))?;
        let contents = Rc::make_mut(&mut self.contents);
        let handle = DescriptorHandle {
            kind,
            value: raw.value,
            table: self.id,
            index: contents.entries.len(),
            texture,
            device: self.device,
        };
        contents.positions.insert(key, handle.index);
        contents.push(handle, resource());
        Ok(handle)
    }

    /// Returns `error` with the limit that a program raises, when it says that
    /// the device has no descriptor left.
    fn explain(&self, error: Error, kind: DescriptorHandleKind) -> Error {
        if error.kind() != ErrorKind::OutOfMemory {
            return error;
        }
        let (what, count) = self.limits.of(kind);
        let detail = format!(
            "the {count} descriptors of the kind {what} that BindlessLimits sets for the device are in use"
        );
        match kind {
            DescriptorHandleKind::Texture | DescriptorHandleKind::ReadWriteTexture => error
                .with_detail(format!(
                    "{detail}, and CommandQueue::wait_on_host can free those of dropped textures and views"
                )),
            DescriptorHandleKind::Buffer
            | DescriptorHandleKind::ReadWriteBuffer
            | DescriptorHandleKind::Sampler
            | DescriptorHandleKind::AccelerationStructure => error.with_detail(detail),
        }
    }
}

/// The snapshot of a table that a command encoder holds.
#[derive(Clone, Debug)]
struct Attachment {
    table: TableId,
    contents: Rc<Contents>,
}

/// The tables that a command encoder holds, which its recording keeps until
/// the queue has received the command buffer.
#[derive(Clone, Debug, Default)]
pub(crate) struct Attachments {
    tables: Vec<Attachment>,
    /// Why no pass can use the entries together, if two of them need one
    /// resource in two states.
    conflict: Option<Rc<str>>,
}

/// The views of textures that submitted command buffers had as entries, each
/// once, with the queue that received them.
///
/// slang-rhi frees the descriptor of a view with its last reference and does
/// not wait for the GPU, so the device keeps these references until a wait
/// shows that the GPU has run every submission.
///
/// A panic leaves at most more views in it than the queue received, which only
/// live longer, so the type is safe to use after an unwind.
#[derive(Debug, Default)]
pub(crate) struct SubmittedViews {
    views: RefCell<HashMap<Address, Owned<ITextureView>>>,
    queue: RefCell<Option<Owned<ICommandQueue>>>,
}

impl UnwindSafe for SubmittedViews {}

impl RefUnwindSafe for SubmittedViews {}

impl SubmittedViews {
    /// Keeps the views of `attachments`, which `queue` is about to receive.
    pub(crate) fn keep(&self, attachments: &Attachments, queue: &Owned<ICommandQueue>) {
        let mut views = self.views.borrow_mut();
        for view in attachments.views() {
            views
                .entry(address_of(view.as_non_null()))
                .or_insert_with(|| view.clone());
        }
        if !views.is_empty() {
            self.queue.borrow_mut().get_or_insert_with(|| queue.clone());
        }
    }

    /// Releases every view, after the queue has run every submission.
    pub(crate) fn release(&self) {
        drop(self.views.take());
        drop(self.queue.take());
    }
}

impl Drop for SubmittedViews {
    fn drop(&mut self) {
        let Some(queue) = self.queue.take() else {
            return;
        };
        if wait_on_host(&queue).is_err() {
            let _leaked = ManuallyDrop::new(queue);
            for view in self.views.take().into_values() {
                let _leaked = ManuallyDrop::new(view);
            }
        }
    }
}

/// A command that brings an entry into the state in which the shaders of a
/// pass use it.
#[derive(Clone, Copy, Debug)]
enum Transition {
    Buffer(NonNull<IBuffer>, ResourceState),
    Texture(NonNull<ITexture>, Subresources, ResourceState),
}

impl Attachments {
    /// Adds the entries of `table`, or replaces those that an earlier call
    /// took from the same table.
    fn attach(&mut self, table: &Table) {
        let contents = Rc::clone(&table.contents);
        match self
            .tables
            .iter_mut()
            .find(|attachment| attachment.table == table.id)
        {
            Some(attachment) => attachment.contents = contents,
            None => self.tables.push(Attachment {
                table: table.id,
                contents,
            }),
        }
        self.conflict = self.find_conflict().map(Rc::from);
    }

    /// Returns whether `other` holds the same snapshots in the same order.
    pub(crate) fn is_same(&self, other: &Self) -> bool {
        self.tables.len() == other.tables.len()
            && self
                .tables
                .iter()
                .zip(&other.tables)
                .all(|(one, other)| Rc::ptr_eq(&one.contents, &other.contents))
    }

    /// Returns whether the buffer whose handles `record` names is a read-write
    /// entry.
    pub(crate) fn can_write(&self, record: RecordKey) -> bool {
        self.tables
            .iter()
            .any(|attachment| attachment.contents.written.contains(&record))
    }

    /// Checks that `handle` names an entry of a snapshot.
    pub(crate) fn check_handle(
        &self,
        handle: &DescriptorHandle,
        operation: Operation,
    ) -> Result<()> {
        let holds = |attachment: &Attachment| {
            attachment.table == handle.table
                && attachment
                    .contents
                    .entries
                    .get(handle.index)
                    .is_some_and(|(entry, _)| entry == handle)
        };
        if self.tables.iter().any(holds) {
            Ok(())
        } else {
            Err(Error::invalid(
                operation,
                "the table of the handle is not attached to the command encoder, or the handle joined the table after it was attached",
            ))
        }
    }

    /// Returns what the crate knows about the handles in the buffer of
    /// `handle`, an entry of a snapshot, or `None` when it is no buffer.
    pub(crate) fn handle_record(&self, handle: &DescriptorHandle) -> Option<HandleRecord> {
        let attachment = self
            .tables
            .iter()
            .find(|attachment| attachment.table == handle.table)?;
        match attachment.contents.entries.get(handle.index)? {
            (_, Resource::Buffer(_, _, record)) => Some(record.clone()),
            _ => None,
        }
    }

    /// Checks that a pass can use `buffer` with `access` outside a table,
    /// where an error of `operation` calls the buffer `what`.
    pub(crate) fn check_buffer(
        &self,
        buffer: NonNull<IBuffer>,
        access: Access,
        what: &str,
        operation: Operation,
    ) -> Result<()> {
        let conflict = self
            .tables
            .iter()
            .filter_map(|attachment| attachment.contents.buffer_access(buffer))
            .find(|entry| *entry == Access::ReadWrite || access == Access::ReadWrite);
        match conflict {
            None => Ok(()),
            Some(entry) => Err(Error::invalid(
                operation,
                format!(
                    "{what} is a {} entry of an attached resource table, and one pass cannot use it both ways, so {WAYS_OUT}",
                    entry.words()
                ),
            )),
        }
    }

    /// Checks that a draw or a dispatch of `operation` in `pass`, whose
    /// pipeline reads the bindless heap, has a table, and that the shaders of
    /// the pass can trace every acceleration structure of the tables.
    fn check_heap(&self, pass: Pass<'_>, operation: Operation) -> Result<()> {
        if self.tables.is_empty() {
            return Err(Error::invalid(
                operation,
                "the pipeline reaches resources through handles, and no resource table is attached to the command encoder",
            ));
        }
        if self.structures().next().is_none() {
            return Ok(());
        }
        match pass {
            Pass::Compute {
                ray_queries: false, ..
            } => Err(Error::unsupported(
                operation,
                "an attached resource table holds an acceleration structure, and a compute kernel traces one only on a device with the feature RayQuery",
            )),
            Pass::Render { .. } => Err(Error::invalid(
                operation,
                "an attached resource table holds an acceleration structure, which the shaders of a render pass cannot trace",
            )),
            Pass::Compute {
                ray_queries: true, ..
            }
            | Pass::RayTracing { .. } => Ok(()),
        }
    }

    fn entries(&self) -> impl Iterator<Item = &Resource> {
        self.tables
            .iter()
            .flat_map(|attachment| &attachment.contents.entries)
            .map(|(_, resource)| resource)
    }

    pub(crate) fn structures(&self) -> impl Iterator<Item = &Retained> {
        self.tables
            .iter()
            .flat_map(|attachment| attachment.contents.structures())
    }

    /// Checks that no two entries need one resource in two states.
    fn check_entries(&self, operation: Operation) -> Result<()> {
        match &self.conflict {
            None => Ok(()),
            Some(conflict) => Err(Error::invalid(operation, conflict.as_ref())),
        }
    }

    fn find_conflict(&self) -> Option<String> {
        self.tables
            .iter()
            .flat_map(|attachment| attachment.contents.writable())
            .find_map(|resource| match resource {
                Resource::Buffer(buffer, ..) => self
                    .tables
                    .iter()
                    .any(|attachment| {
                        let address = address_of(buffer.as_non_null());
                        let kind = Access::ReadOnly.buffer_kind();
                        attachment.contents.find(address, kind).is_some()
                    })
                    .then(|| {
                        "one attached resource table holds a buffer as a read-only entry and another holds it as a read-write entry".to_owned()
                    }),
                Resource::Texture { texture, range, .. } => self
                    .texture_conflict(texture.as_non_null(), *range, Some(Access::ReadWrite))
                    .map(|((mip, layer), _)| {
                        format!(
                            "the attached resource tables hold the mip level {mip} of the layer {layer} of one texture as a read-only and as a read-write entry"
                        )
                    }),
                Resource::Sampler(_) | Resource::AccelerationStructure(_) => None,
            })
    }

    /// Checks that a pass can use `range` of `texture` with `access` through a
    /// parameter.
    pub(crate) fn check_texture(
        &self,
        texture: NonNull<ITexture>,
        range: Subresources,
        access: Access,
    ) -> Result<()> {
        match self.texture_conflict(texture, range, Some(access)) {
            None => Ok(()),
            Some(((mip, layer), entry)) => Err(Error::invalid(
                Operation::SetTexture,
                format!(
                    "the mip level {mip} of the layer {layer} of the texture is a {} entry of an attached resource table, and one pass cannot use it both ways, so {WAYS_OUT}",
                    entry.words()
                ),
            )),
        }
    }

    fn texture_conflict(
        &self,
        texture: NonNull<ITexture>,
        range: Subresources,
        access: Option<Access>,
    ) -> Option<((u32, u32), Access)> {
        self.tables
            .iter()
            .find_map(|attachment| attachment.contents.texture_conflict(texture, range, access))
    }

    /// Returns the records of the handles in the buffers that are read-write
    /// entries.
    pub(crate) fn written_buffers(&self) -> impl Iterator<Item = &HandleRecord> {
        self.tables
            .iter()
            .flat_map(|attachment| attachment.contents.writable())
            .filter_map(|resource| match resource {
                Resource::Buffer(_, _, handles) => Some(handles),
                Resource::Texture { .. }
                | Resource::Sampler(_)
                | Resource::AccelerationStructure(_) => None,
            })
    }

    /// Returns the views of the entries that are not whole textures.
    pub(crate) fn views(&self) -> impl Iterator<Item = &Owned<ITextureView>> {
        self.entries().filter_map(|resource| match resource {
            Resource::Texture { view, .. } => view.as_ref(),
            Resource::Buffer(..) | Resource::Sampler(_) | Resource::AccelerationStructure(_) => {
                None
            }
        })
    }

    /// Checks that no entry covers the subresources of one of `targets`,
    /// which a pass writes.
    fn check_targets(
        &self,
        targets: &[(NonNull<ITexture>, Subresources)],
        operation: Operation,
    ) -> Result<()> {
        let covered = targets
            .iter()
            .find_map(|(target, written)| self.texture_conflict(*target, *written, None));
        match covered {
            None => Ok(()),
            Some(((mip, layer), _)) => Err(Error::invalid(
                operation,
                format!(
                    "a target of the pass is the mip level {mip} of the layer {layer} of a texture that is an entry of an attached resource table, so {WAYS_OUT}"
                ),
            )),
        }
    }

    /// Returns the commands that bring every entry into its state.
    fn transitions(&self) -> impl Iterator<Item = Transition> {
        self.entries().filter_map(|resource| match resource {
            Resource::Buffer(buffer, access, _) => {
                Some(Transition::Buffer(buffer.as_non_null(), access.state()))
            }
            Resource::Texture {
                texture,
                range,
                access,
                ..
            } => Some(Transition::Texture(
                texture.as_non_null(),
                *range,
                access.state(),
            )),
            Resource::Sampler(_) | Resource::AccelerationStructure(_) => None,
        })
    }
}

/// What a program can do about a pass that conflicts with an attached table.
const WAYS_OUT: &str = "record the pass before the encoder attaches the table, or in another command encoder without the table";

/// Prepares the entries of the attached tables for a pass that `operation`
/// begins and that writes `targets`: checks that the pass can use them, keeps
/// their acceleration structures at the place of the pass among the commands,
/// and records the state of each entry.
///
/// # Safety
///
/// `encoder` must be live, belong to the device of the tables, be not
/// finished, and have no open pass.
pub(crate) unsafe fn prepare_pass(
    encoder: NonNull<ICommandEncoder>,
    recording: &RefCell<Recording>,
    targets: &[(NonNull<ITexture>, Subresources)],
    operation: Operation,
) -> Result<()> {
    let mut recording = recording.borrow_mut();
    recording.handles_mut().begin_pass();
    let attachments = recording.attachments().clone();
    attachments.check_entries(operation)?;
    attachments.check_targets(targets, operation)?;
    let mut traced = false;
    for structure in attachments.structures() {
        recording.check_entry(structure, operation)?;
        traced = true;
    }
    recording.retain_entries(attachments.structures());
    for transition in attachments.transitions() {
        // SAFETY: the caller guarantees the conditions on `encoder`, and the
        // transition names a resource of `attachments`, which keeps it live,
        // of the device of the encoder.
        unsafe { record_transition(encoder, transition) };
    }
    if traced {
        // SAFETY: the caller guarantees the conditions on `encoder`.
        unsafe { record_global_barrier(encoder) };
    }
    Ok(())
}

/// Records `transition`.
///
/// # Safety
///
/// `encoder` must be live, be not finished, and have no open pass, and the
/// resource of `transition` must be live, belong to the device of the encoder,
/// and have the usage of its state.
unsafe fn record_transition(encoder: NonNull<ICommandEncoder>, transition: Transition) {
    let encoder = encoder.as_ptr();
    match transition {
        Transition::Buffer(buffer, state) => {
            guard::call("ICommandEncoder::setBufferState", || {
                // SAFETY: the caller guarantees each condition of the call.
                unsafe { ICommandEncoder::setBufferState(encoder, buffer.as_ptr(), state) }
            });
        }
        Transition::Texture(texture, range, state) => {
            let range = range.to_raw();
            guard::call("ICommandEncoder::setTextureState", || {
                // SAFETY: the caller guarantees each condition of the call,
                // and `range` is a live range of subresources of the texture.
                unsafe {
                    ICommandEncoder::setTextureState(
                        encoder,
                        texture.as_ptr(),
                        &raw const range,
                        state,
                    );
                }
            });
        }
    }
}

/// Checks that `operation`, a draw or a dispatch in `pass`, can run a pipeline
/// whose use of the bindless heap is `heap`.
pub(crate) fn check_heap_use(heap: HeapUse, pass: Pass<'_>, operation: Operation) -> Result<()> {
    match heap {
        HeapUse::None => Ok(()),
        HeapUse::Reads => pass
            .recording()
            .borrow()
            .attachments()
            .check_heap(pass, operation),
    }
}

/// Whether the generated code of a program reaches resources through the
/// bindless heap, the descriptors of the entries of resource tables.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum HeapUse {
    #[default]
    None,
    Reads,
}

impl CommandEncoder {
    /// Makes the entries that `table` holds now available to every later pass
    /// of the encoder.
    ///
    /// The encoder keeps each entry alive until
    /// [`CommandQueue::submit`](crate::CommandQueue::submit) has received the
    /// command buffer, so a program can drop the table and its resources
    /// before that. An entry that joins the table after this call needs
    /// another call. An encoder can have several tables attached.
    ///
    /// The first entry that joins a table after a call copies the list of its
    /// entries, as long as an encoder or a bind that it recorded holds the
    /// earlier list. Add all entries that you know before you attach the table.
    ///
    /// Before each later pass, the encoder brings every entry into the state
    /// in which the shaders use it, whether or not the pass uses the table. A
    /// texture that a pass draws into before this call is therefore ready when
    /// a shader of a later pass reads it through its handle. The cost is one
    /// command for each buffer and each texture in each pass.
    ///
    /// A later pass fails with an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// it needs a resource in two states:
    ///
    /// - A target of a render pass covers a subresource that an entry covers. So
    ///   a texture that is an entry can be a target only of a pass before this
    ///   call or of another encoder.
    /// - A parameter, a vertex buffer, an index buffer, or the argument buffer
    ///   of an indirect command is a buffer that is a read-write entry.
    /// - A parameter that a shader writes is a buffer that is a read-only
    ///   entry.
    /// - A parameter covers a subresource, one mip level of one layer of a
    ///   texture, that an entry covers, and only one of them is read-write.
    /// - A read-only and a read-write entry cover one subresource.
    /// - Two attached tables hold one buffer with different access.
    ///
    /// It also fails when the encoder has recorded a build of or a copy into
    /// an acceleration structure that is an entry, or into a bottom-level
    /// structure that an entry names. Submit that command buffer first.
    ///
    /// The crate checks the handle of each parameter and the handles in each
    /// buffer that the shaders of a pass reach, but not which of them a shader
    /// picks. The source of a shader has to meet these conditions, because a
    /// read through a value that is no handle of an entry has no defined
    /// behaviour:
    ///
    /// - An index with which it picks a handle from a buffer lies within the
    ///   buffer.
    /// - It builds no handle from numbers. That includes a load of a type that
    ///   holds a handle from a byte-address buffer, such as
    ///   `bytes.Load<Material>(0)`, and a read of such a type through an address
    ///   that the shader takes from data.
    /// - It does not turn a handle into a resource with `bit_cast`, such as
    ///   `bit_cast<StructuredBuffer<float>>(handle)`. On the CPU and on CUDA,
    ///   Slang does not report that such code uses a handle, so the crate makes
    ///   none of its checks of handles.
    /// - No field of a structure that holds a handle has the attribute
    ///   `[[vk::offset(n)]]`. Slang reports another place for such a field than
    ///   the one that the shader reads, and the crate cannot find the attribute.
    /// - A structured buffer whose elements hold handles has the default or the
    ///   scalar data layout. For any other, such as `Std430DataLayout`, Slang
    ///   reports other offsets than the shader reads, so the crate checks other
    ///   bytes than the shader uses.
    /// - It samples a texture only with a sampler that suits it, as
    ///   [`ShaderObject::set_sampler`](crate::ShaderObject::set_sampler)
    ///   describes, when it reaches either of them by a handle. The bind of a
    ///   pipeline that uses handles makes no check of samplers and textures.
    /// - No type behind a handle names an `extern` type, a global type parameter,
    ///   or an `extern` constant as the length of an array, because Slang can
    ///   then crash the process when a pipeline is created.
    /// - It marks with `nonuniform` a handle that differs between the threads of
    ///   one dispatch, the pixels of one draw, or the rays of one trace.
    ///
    /// The bind of a pipeline that uses handles fails when a parameter can lead
    /// to a handle that the crate does not find:
    ///
    /// - The type of a parameter, or of an element of a buffer, holds a handle in
    ///   an `Optional`, in a `Tuple`, in another type whose parts Slang does not
    ///   show, or behind a pointer, or it is an interface. The same types without
    ///   a handle are allowed, except for an interface.
    /// - A `GLSLShaderStorageBuffer` or a `TextureBuffer` holds handles.
    /// - An element of a structured buffer holds more than 4096 handles, or an
    ///   array without a length. Behind a handle, an array whose length another
    ///   module sets counts as one without a length.
    /// - The types that the handles of a parameter lead to nest more than 64
    ///   levels deep.
    /// - Slang gives no offset for a handle, such as for one that follows an array
    ///   without a length.
    /// - The elements of a read-write structured buffer hold handles. Only the
    ///   program writes handles into a buffer, with
    ///   [`Device::create_buffer_with_handles`] and
    ///   [`CommandEncoder::upload_buffer_with_handles`].
    /// - A type holds a `uint2` or a `uint64_t` where Slang does not show the
    ///   declared type, as in a `Tuple`, because a handle looks the same there.
    ///
    /// The bind also fails for such a parameter when no shader uses it, because
    /// Slang does not tell which parameters lead a shader to a handle.
    ///
    /// Between two passes, the encoder makes the second one wait for what the
    /// shaders of the first one wrote through a read-write entry. The dispatches
    /// or the draws of one pass can run at the same time. When one of them reads
    /// or writes what another one wrote through an entry, give each a pass of its
    /// own.
    ///
    /// # Examples
    ///
    /// See the example of [`ResourceTable`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// `table` belongs to another device.
    pub fn attach_resource_table(&mut self, table: &ResourceTable) -> Result<()> {
        check_device(
            table.device.as_non_null(),
            self.device().as_non_null(),
            "the resource table",
            Operation::AttachResourceTable,
        )?;
        self.recording()
            .borrow_mut()
            .attachments_mut()
            .attach(&table.table);
        Ok(())
    }
}

#[cfg(test)]
impl Attachments {
    /// Returns the snapshot of one table that holds `buffer` with `access`,
    /// and the handle of the entry, whose value is 77.
    pub(crate) fn of_buffer(buffer: Owned<IBuffer>, access: Access) -> (Self, DescriptorHandle) {
        let mut table = Table::new((DeviceId(0), TableId(0)), BindlessLimits::new());
        let handle = table
            .add_buffer((buffer, &HandleRecord::default()), access, |out| {
                out.value = 77;
                SlangResult::SLANG_OK
            })
            .expect("the buffer joins the table");
        let mut attachments = Self::default();
        attachments.attach(&table);
        (attachments, handle)
    }
}

/// A table of fake buffers for the tests of the handles in buffers.
#[cfg(test)]
pub(crate) struct FakeTable {
    table: Table,
    log: crate::fake::Log,
}

#[cfg(test)]
impl FakeTable {
    /// The device of the table.
    pub(crate) const DEVICE: DeviceId = DeviceId(8);

    pub(crate) fn new(number: u64) -> Self {
        Self {
            table: Table::new((Self::DEVICE, TableId(number)), BindlessLimits::new()),
            log: crate::fake::Log::new(),
        }
    }

    /// Adds a new buffer without known handles, whose handle has the value
    /// `value`.
    pub(crate) fn add(&mut self, value: u64) -> DescriptorHandle {
        self.add_with(value, &HandleRecord::default())
    }

    /// Adds a new buffer, which holds the handles of `record`.
    pub(crate) fn add_with(&mut self, value: u64, record: &HandleRecord) -> DescriptorHandle {
        self.add_as(value, record, Access::ReadOnly)
    }

    /// Adds a new buffer that shaders write, which holds the handles of
    /// `record`.
    pub(crate) fn add_written(&mut self, value: u64, record: &HandleRecord) -> DescriptorHandle {
        self.add_as(value, record, Access::ReadWrite)
    }

    fn add_as(&mut self, value: u64, record: &HandleRecord, access: Access) -> DescriptorHandle {
        let raw = crate::fake::FakeBuffer::create(&self.log, "buffer");
        // SAFETY: the new fake buffer carries one reference, which `adopt`
        // takes.
        let buffer = unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null");
        self.table
            .add_buffer((buffer, record), access, |out| {
                out.value = value;
                SlangResult::SLANG_OK
            })
            .expect("the buffer joins the table")
    }

    /// Adds `structure`, whose handle has the value `value`.
    pub(crate) fn add_structure(&mut self, value: u64, structure: &Retained) -> DescriptorHandle {
        self.table
            .add(
                (
                    structure.address(),
                    DescriptorHandleKind::AccelerationStructure,
                ),
                None,
                || Resource::AccelerationStructure(structure.clone()),
                |out| {
                    out.value = value;
                    SlangResult::SLANG_OK
                },
            )
            .expect("the structure joins the table")
    }

    /// Returns the snapshot of the table alone.
    pub(crate) fn attached(&self) -> Attachments {
        let mut attachments = Attachments::default();
        attachments.attach(&self.table);
        attachments
    }

    /// Returns the snapshots of two tables.
    pub(crate) fn both(one: &Self, other: &Self) -> Attachments {
        let mut attachments = one.attached();
        attachments.attach(&other.table);
        attachments
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::ptr::NonNull;

    use slang_compiler_sys::{SlangImageFormat, SlangResult};
    use slang_rhi_sys::{ICommandQueue, ITexture, ITextureView, ResourceState};

    use super::{
        Access, Attachments, BindlessLimits, DescriptorHandle, DescriptorHandleKind, HandleType,
        HeapUse, Resource, SubmittedViews, Table, TableId, Texels, Transition, check_heap_use,
        check_sampler, check_texture, prepare_pass,
    };
    use crate::ErrorKind;
    use crate::acceleration::{Recording, Retained};
    use crate::buffer_handles::HandleRecord;
    use crate::device::DeviceId;
    use crate::device::DeviceType;
    use crate::error::{Error, Operation};
    use crate::fake::{Event, FakeAccelerationStructure, FakeBuffer, FakeEncoder, FakeQueue, Log};
    use crate::format::{Format, TexelKind};
    use crate::owned::Owned;
    use crate::ray_tracing::RayTracingPipelineFlags;
    use crate::sampler::SamplerKind;
    use crate::shader_object::{Pass, TextureRecord, TextureType};
    use crate::texture::{TextureDimension, TextureUsage};
    use crate::texture_access::Subresources;

    /// The whole of a texture with one mip level and one layer.
    const WHOLE: Subresources = Subresources {
        mip: 0,
        mip_count: 1,
        layer: 0,
        layer_count: 1,
    };
    const TEXELS: Texels = Texels {
        dimension: TextureDimension::D2,
        format: Format::Rgba8Unorm,
    };
    const LIMITS: BindlessLimits = BindlessLimits::new();
    const DEVICE: DeviceId = DeviceId(8);

    fn buffer(log: &Log, name: &'static str) -> Owned<slang_rhi_sys::IBuffer> {
        // SAFETY: the new fake buffer carries one reference, which `adopt`
        // takes.
        unsafe { Owned::adopt(FakeBuffer::create(log, name).as_ptr()) }.expect("non-null")
    }

    /// A fake buffer under the interface of a texture. The tests count only
    /// its references, which both interfaces inherit from one base.
    fn texture(log: &Log, name: &'static str) -> Owned<ITexture> {
        let raw = FakeBuffer::create(log, name).cast::<ITexture>();
        // SAFETY: the new fake carries one reference, which `adopt` takes, and
        // the crate calls only `addRef` and `release` on it, which sit at the
        // same places of both vtables.
        unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null")
    }

    fn structure(log: &Log, name: &'static str) -> Retained {
        let raw = FakeAccelerationStructure::create(log, name);
        // SAFETY: the new fake structure carries one reference, which `adopt`
        // takes.
        Retained::of(unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null"))
    }

    fn add_buffer(
        table: &mut Table,
        buffer: Owned<slang_rhi_sys::IBuffer>,
        access: Access,
        value: u64,
    ) -> crate::Result<DescriptorHandle> {
        table.add_buffer((buffer, &HandleRecord::default()), access, |out| {
            out.value = value;
            SlangResult::SLANG_OK
        })
    }

    fn add_texture(
        table: &mut Table,
        texture: &Owned<ITexture>,
        range: Subresources,
    ) -> DescriptorHandle {
        table
            .add_texture(
                (texture.clone(), None),
                TEXELS,
                (range, Access::ReadOnly),
                |out| {
                    out.value = 3;
                    SlangResult::SLANG_OK
                },
            )
            .expect("the texture joins the table")
    }

    /// A fake buffer under the interface of a view, as [`texture`] has one.
    fn view(log: &Log, name: &'static str) -> Owned<ITextureView> {
        let raw = FakeBuffer::create(log, name).cast::<ITextureView>();
        // SAFETY: the new fake carries one reference, which `adopt` takes, and
        // the crate calls only `addRef` and `release` on it, which sit at the
        // same places of both vtables.
        unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null")
    }

    fn add_view(
        table: &mut Table,
        texture: &Owned<ITexture>,
        view: &Owned<ITextureView>,
        used: (Subresources, Access),
    ) -> DescriptorHandle {
        table
            .add_texture((texture.clone(), Some(view.clone())), TEXELS, used, |out| {
                out.value = 5;
                SlangResult::SLANG_OK
            })
            .expect("the view joins the table")
    }

    fn add_structure(table: &mut Table, structure: &Retained, address: usize) -> DescriptorHandle {
        table
            .add(
                (address, DescriptorHandleKind::AccelerationStructure),
                None,
                || Resource::AccelerationStructure(structure.clone()),
                |out| {
                    out.value = 4;
                    SlangResult::SLANG_OK
                },
            )
            .expect("the structure joins the table")
    }

    fn attached(tables: &[&Table]) -> Attachments {
        let mut attachments = Attachments::default();
        for table in tables {
            attachments.attach(table);
        }
        attachments
    }

    #[track_caller]
    fn assert_error(
        result: crate::Result<impl Sized>,
        operation: Operation,
        kind: ErrorKind,
        text: &str,
    ) {
        let error: Error = result.err().expect("the call is refused");
        assert_eq!(error.kind(), kind, "{error}");
        assert_eq!(error.operation(), operation, "{error}");
        assert!(error.to_string().contains(text), "{error}");
    }

    fn assert_send_sync<T: Send + Sync + 'static>() {}

    #[test]
    fn the_value_types_of_resource_tables_are_send_and_sync() {
        assert_send_sync::<BindlessLimits>();
        assert_send_sync::<DescriptorHandle>();
        assert_send_sync::<DescriptorHandleKind>();
    }

    #[test]
    fn the_default_limits_are_those_of_the_header_and_each_builder_sets_its_count() {
        let native = |limits: BindlessLimits| {
            let raw = limits.to_raw();
            [
                raw.bufferCount,
                raw.textureCount,
                raw.samplerCount,
                raw.combinedTextureSamplerCount,
                raw.accelerationStructureCount,
            ]
        };
        let header = slang_rhi_sys::BindlessDesc::default();
        assert_eq!(
            native(BindlessLimits::default()),
            [
                header.bufferCount,
                header.textureCount,
                header.samplerCount,
                header.combinedTextureSamplerCount,
                header.accelerationStructureCount,
            ]
        );
        let limits = LIMITS
            .with_buffers(1)
            .with_textures(2)
            .with_samplers(3)
            .with_combined_texture_samplers(4)
            .with_acceleration_structures(5);
        assert_eq!(native(limits), [1, 2, 3, 4, 5]);
    }

    #[test]
    fn limits_of_zero_or_with_too_large_a_sum_are_refused() {
        let refused = |limits: BindlessLimits, device_type, text: &str| {
            assert_error(
                limits.check(device_type),
                Operation::CreateDevice,
                ErrorKind::InvalidArgument,
                text,
            );
        };
        let vulkan = DeviceType::Vulkan;
        for device_type in [DeviceType::Default, vulkan, DeviceType::D3d12] {
            LIMITS
                .check(device_type)
                .expect("the default limits are valid");
        }
        let most = BindlessLimits::MAX_DESCRIPTORS - (1024 + 128 + 1024 + 128);
        LIMITS
            .with_textures(most)
            .check(vulkan)
            .expect("the sum is the largest one");
        refused(
            LIMITS.with_textures(most + 1),
            vulkan,
            "is larger than 262144",
        );
        refused(
            LIMITS.with_textures(u32::MAX).with_buffers(u32::MAX),
            vulkan,
            "the sum",
        );
        let samplers = LIMITS.with_samplers(1025);
        samplers.check(vulkan).expect("Vulkan has no such limit");
        refused(
            samplers,
            DeviceType::D3d12,
            "Direct3D 12 allows at most 1024",
        );
        LIMITS
            .with_samplers(1024)
            .with_combined_texture_samplers(4096)
            .check(DeviceType::D3d12)
            .expect("the samplers fit");
        for (limits, what) in [
            (LIMITS.with_buffers(0), "buffers"),
            (LIMITS.with_textures(0), "textures"),
            (LIMITS.with_samplers(0), "samplers"),
            (
                LIMITS.with_combined_texture_samplers(0),
                "combined texture-samplers",
            ),
            (
                LIMITS.with_acceleration_structures(0),
                "acceleration structures",
            ),
        ] {
            refused(
                limits,
                vulkan,
                &format!("the bindless limit of {what} is 0"),
            );
        }
    }

    #[test]
    fn a_full_range_names_the_kind_of_descriptor_and_its_limit_and_adds_no_entry() {
        let log = Log::new();
        let mut table = Table::new(
            (DEVICE, TableId(0)),
            LIMITS.with_buffers(5).with_samplers(9),
        );
        assert_error(
            table.add_buffer(
                (buffer(&log, "buffer"), &HandleRecord::default()),
                Access::ReadOnly,
                |_out| SlangResult::SLANG_E_OUT_OF_MEMORY,
            ),
            Operation::GetDescriptorHandle,
            ErrorKind::OutOfMemory,
            "the 5 descriptors of the kind buffer",
        );
        for (kind, text) in [
            (
                DescriptorHandleKind::Sampler,
                "the 9 descriptors of the kind sampler",
            ),
            (DescriptorHandleKind::Texture, "CommandQueue::wait_on_host"),
        ] {
            assert_error(
                table.add(
                    (16, kind),
                    None,
                    || Resource::AccelerationStructure(structure(&log, "unused")),
                    |_out| SlangResult::SLANG_E_OUT_OF_MEMORY,
                ),
                Operation::GetDescriptorHandle,
                ErrorKind::OutOfMemory,
                text,
            );
        }
        let other = table
            .add_buffer(
                (buffer(&log, "other"), &HandleRecord::default()),
                Access::ReadOnly,
                |_out| SlangResult::SLANG_FAIL,
            )
            .expect_err("the call fails");
        assert_eq!(other.kind(), ErrorKind::Failed);
        assert!(!other.to_string().contains("descriptors"), "{other}");
        assert!(table.contents.entries.is_empty());
    }

    #[test]
    fn a_table_returns_the_first_handle_of_an_entry_again_and_refuses_the_other_access() {
        let log = Log::new();
        let mut table = Table::new((DEVICE, TableId(3)), LIMITS);
        let one = buffer(&log, "one");
        let first = add_buffer(&mut table, one.clone(), Access::ReadOnly, 5).expect("it joins");
        let again = table
            .add_buffer(
                (one.clone(), &HandleRecord::default()),
                Access::ReadOnly,
                |_out| SlangResult::SLANG_FAIL,
            )
            .expect("it is an entry");
        assert_eq!(first, again);
        assert_eq!(first.kind(), DescriptorHandleKind::Buffer);
        assert_eq!(first.to_bytes(), [5, 0, 0, 0, 0, 0, 0, 0]);
        assert_error(
            add_buffer(&mut table, one, Access::ReadWrite, 6),
            Operation::GetDescriptorHandle,
            ErrorKind::InvalidArgument,
            "is a read-only entry",
        );
        let two = buffer(&log, "two");
        add_buffer(&mut table, two.clone(), Access::ReadWrite, 7).expect("it joins");
        assert_error(
            add_buffer(&mut table, two, Access::ReadOnly, 8),
            Operation::GetDescriptorHandle,
            ErrorKind::InvalidArgument,
            "is a read-write entry",
        );
    }

    #[test]
    fn an_attachment_holds_the_entries_of_its_call_and_a_second_one_adds_the_later_ones() {
        let log = Log::new();
        let mut table = Table::new((DEVICE, TableId(0)), LIMITS);
        let operation = Operation::SetDescriptorHandle;
        let early =
            add_buffer(&mut table, buffer(&log, "early"), Access::ReadOnly, 1).expect("it joins");
        let mut attachments = attached(&[&table]);
        let late =
            add_buffer(&mut table, buffer(&log, "late"), Access::ReadOnly, 2).expect("it joins");
        attachments
            .check_handle(&early, operation)
            .expect("it is in the snapshot");
        let missing = |attachments: &Attachments, handle: &DescriptorHandle| {
            assert_error(
                attachments.check_handle(handle, operation),
                operation,
                ErrorKind::InvalidArgument,
                "is not attached to the command encoder",
            );
        };
        missing(&attachments, &late);
        attachments.attach(&table);
        assert_eq!(attachments.tables.len(), 1);
        attachments
            .check_handle(&late, operation)
            .expect("the second call takes it");

        let mut other = Table::new((DEVICE, TableId(1)), LIMITS);
        let foreign =
            add_buffer(&mut other, buffer(&log, "foreign"), Access::ReadOnly, 1).expect("it joins");
        missing(&attachments, &foreign);
        missing(&Attachments::default(), &early);
        missing(&attachments, &DescriptorHandle { value: 9, ..early });
    }

    #[test]
    fn a_recording_keeps_the_entries_of_a_dropped_table_until_it_is_applied() {
        let log = Log::new();
        let mut table = Table::new((DEVICE, TableId(0)), LIMITS);
        add_buffer(&mut table, buffer(&log, "buffer"), Access::ReadOnly, 1).expect("it joins");
        let image = texture(&log, "texture");
        add_texture(&mut table, &image, WHOLE);
        drop(image);
        let mut recording = Recording::default();
        recording.attachments_mut().attach(&table);
        drop(table);
        let freed = || {
            log.events()
                .into_iter()
                .filter(|event| matches!(event, Event::Freed { .. }))
                .collect::<Vec<_>>()
        };
        assert_eq!(freed(), []);
        recording.apply();
        assert_eq!(freed(), [Event::freed("buffer"), Event::freed("texture")]);
    }

    #[test]
    fn each_pass_records_the_state_of_each_buffer_and_a_barrier_for_a_structure() {
        let log = Log::new();
        let encoder = FakeEncoder::create(&log, "encoder");
        let mut table = Table::new((DEVICE, TableId(0)), LIMITS);
        add_buffer(&mut table, buffer(&log, "read"), Access::ReadOnly, 1).expect("it joins");
        add_buffer(&mut table, buffer(&log, "write"), Access::ReadWrite, 2).expect("it joins");
        let recording = RefCell::new(Recording::default());
        recording.borrow_mut().attachments_mut().attach(&table);
        let calls = || {
            log.events()
                .into_iter()
                .filter(|event| matches!(event, Event::SetBufferState { .. } | Event::Call { .. }))
                .collect::<Vec<_>>()
        };
        let prepare = || {
            // SAFETY: the fake encoder lives until the test releases it below,
            // and it has no pass.
            unsafe { prepare_pass(encoder, &recording, &[], Operation::BeginComputePass) }
                .expect("the entries agree");
        };
        let states = [
            Event::set_buffer_state("encoder", "read", ResourceState::ShaderResource),
            Event::set_buffer_state("encoder", "write", ResourceState::UnorderedAccess),
        ];
        prepare();
        assert_eq!(calls(), states);
        prepare();
        assert_eq!(calls()[2..], states);
        let mut scene = Table::new((DEVICE, TableId(1)), LIMITS);
        add_structure(&mut scene, &structure(&log, "scene"), 16);
        recording.borrow_mut().attachments_mut().attach(&scene);
        prepare();
        assert_eq!(calls()[4..6], states);
        assert_eq!(calls()[6..], [Event::call("encoder", "globalBarrier")]);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeEncoder::release_raw(encoder) };
    }

    #[test]
    fn the_state_of_a_texture_covers_the_subresources_of_its_entry() {
        let log = Log::new();
        let image = texture(&log, "texture");
        let range = range([3, 4], [1, 2]);
        let mut table = Table::new((DEVICE, TableId(0)), LIMITS);
        add_texture(&mut table, &image, range);
        let transitions: Vec<Transition> = attached(&[&table]).transitions().collect();
        let [Transition::Texture(raw, covered, state)] = transitions[..] else {
            panic!("{transitions:?}");
        };
        assert_eq!(raw, image.as_non_null());
        assert_eq!(state, ResourceState::ShaderResource);
        assert_eq!(covered, range);

        let mut table = Table::new((DEVICE, TableId(1)), LIMITS);
        add_view(
            &mut table,
            &image,
            &view(&log, "view"),
            (range, Access::ReadWrite),
        );
        let transitions: Vec<Transition> = attached(&[&table]).transitions().collect();
        assert!(
            matches!(
                transitions[..],
                [Transition::Texture(raw, covered, ResourceState::UnorderedAccess)]
                    if raw == image.as_non_null() && covered == range
            ),
            "{transitions:?}"
        );
    }

    #[test]
    fn a_view_is_an_entry_of_its_own_that_each_later_addition_of_it_finds() {
        let log = Log::new();
        let image = texture(&log, "texture");
        let (one, other) = (view(&log, "one"), view(&log, "other"));
        let mut table = Table::new((DEVICE, TableId(0)), LIMITS);
        let read = (WHOLE, Access::ReadOnly);
        let handles = [
            add_texture(&mut table, &image, WHOLE),
            add_view(&mut table, &image, &one, read),
            add_view(&mut table, &image, &other, read),
        ];
        assert_eq!(handles.map(|handle| handle.entry().1), [0, 1, 2]);
        assert_eq!(add_view(&mut table, &image, &one, read), handles[1]);
        assert_eq!(attached(&[&table]).transitions().count(), 3);
        assert_eq!(attached(&[&table]).views().count(), 2);
    }

    #[test]
    fn a_texture_joins_a_table_only_with_the_usage_and_the_shape_of_its_access() {
        let both = TextureUsage::SHADER_RESOURCE | TextureUsage::UNORDERED_ACCESS;
        let layers = range([1, 1], [2, 3]);
        for (dimension, covered, access) in [
            (
                TextureDimension::CubeArray,
                range([0, 4], [0, 12]),
                Access::ReadOnly,
            ),
            (TextureDimension::D2Array, layers, Access::ReadWrite),
            (TextureDimension::D3, WHOLE, Access::ReadWrite),
        ] {
            check_texture(both, dimension, covered, access)
                .unwrap_or_else(|error| panic!("{dimension:?}: {error}"));
        }
        let d2 = TextureDimension::D2;
        for (usage, dimension, covered, access, text) in [
            (
                TextureUsage::UNORDERED_ACCESS,
                d2,
                WHOLE,
                Access::ReadOnly,
                "needs the use SHADER_RESOURCE",
            ),
            (
                TextureUsage::SHADER_RESOURCE,
                d2,
                WHOLE,
                Access::ReadWrite,
                "needs the use UNORDERED_ACCESS",
            ),
            (
                both,
                d2,
                range([0, 2], [0, 1]),
                Access::ReadWrite,
                "this use covers 2",
            ),
            (
                both,
                TextureDimension::Cube,
                WHOLE,
                Access::ReadWrite,
                "is a cube",
            ),
            (
                both,
                TextureDimension::CubeArray,
                WHOLE,
                Access::ReadWrite,
                "is a cube",
            ),
        ] {
            assert_error(
                check_texture(usage, dimension, covered, access),
                Operation::GetDescriptorHandle,
                ErrorKind::InvalidArgument,
                text,
            );
        }
    }

    #[test]
    fn a_comparison_sampler_joins_no_table() {
        let kind = |compares| SamplerKind {
            linear: true,
            compares,
        };
        check_sampler(kind(false)).expect("the sampler does not compare");
        assert_error(
            check_sampler(kind(true)),
            Operation::GetDescriptorHandle,
            ErrorKind::InvalidArgument,
            "no handle of a comparison sampler",
        );
    }

    #[test]
    fn two_entries_share_a_subresource_only_with_the_same_access() {
        let log = Log::new();
        let (image, other) = (texture(&log, "texture"), texture(&log, "other"));
        let operation = Operation::BeginComputePass;
        let written = (range([1, 1], [2, 2]), Access::ReadWrite);
        for (texture, used, conflict) in [
            (&image, (range([1, 1], [0, 2]), Access::ReadOnly), false),
            (&image, (range([1, 1], [4, 9]), Access::ReadOnly), false),
            (&image, (range([2, 3], [0, 9]), Access::ReadOnly), false),
            (&image, (range([1, 1], [3, 1]), Access::ReadWrite), false),
            (&other, (range([0, 9], [0, 9]), Access::ReadOnly), false),
            (&image, (range([0, 9], [3, 9]), Access::ReadOnly), true),
        ] {
            let table = |number| Table::new((DEVICE, TableId(number)), LIMITS);
            let (mut one, mut same, mut second) = (table(0), table(0), table(1));
            let (first_view, second_view) = (view(&log, "first"), view(&log, "second"));
            add_view(&mut one, &image, &first_view, written);
            add_view(&mut same, &image, &first_view, written);
            add_view(&mut same, texture, &second_view, used);
            add_view(&mut second, texture, &second_view, used);
            for attachments in [
                attached(&[&same]),
                attached(&[&one, &second]),
                attached(&[&second, &one]),
            ] {
                let result = attachments.check_entries(operation);
                if conflict {
                    assert_error(
                        result,
                        operation,
                        ErrorKind::InvalidArgument,
                        "the mip level 1 of the layer 3 of one texture",
                    );
                } else {
                    result.unwrap_or_else(|error| panic!("{used:?}: {error}"));
                }
            }
        }
    }

    #[test]
    fn a_parameter_shares_a_subresource_with_an_entry_only_with_its_access() {
        let log = Log::new();
        let image = texture(&log, "texture");
        let mut table = Table::new((DEVICE, TableId(0)), LIMITS);
        for (name, used) in [
            ("read", (range([0, 1], [0, 2]), Access::ReadOnly)),
            ("write", (range([1, 1], [0, 2]), Access::ReadWrite)),
        ] {
            add_view(&mut table, &image, &view(&log, name), used);
        }
        let attachments = attached(&[&table]);
        let check =
            |covered, access| attachments.check_texture(image.as_non_null(), covered, access);
        for (covered, access) in [
            (range([0, 1], [0, 2]), Access::ReadOnly),
            (range([1, 1], [0, 2]), Access::ReadWrite),
            (range([0, 1], [2, 1]), Access::ReadWrite),
            (range([1, 1], [2, 1]), Access::ReadOnly),
            (range([2, 1], [0, 2]), Access::ReadOnly),
        ] {
            check(covered, access).unwrap_or_else(|error| panic!("{covered:?}: {error}"));
        }
        for (covered, access, text) in [
            (
                range([0, 1], [1, 4]),
                Access::ReadWrite,
                "the mip level 0 of the layer 1 of the texture is a read-only entry",
            ),
            (
                range([0, 3], [0, 1]),
                Access::ReadOnly,
                "the mip level 1 of the layer 0 of the texture is a read-write entry",
            ),
        ] {
            assert_error(
                check(covered, access),
                Operation::SetTexture,
                ErrorKind::InvalidArgument,
                text,
            );
        }
    }

    /// A queue and the views that a device keeps for it, with one view that a
    /// snapshot held before the queue received it.
    fn submitted(log: &Log) -> (Owned<ICommandQueue>, SubmittedViews) {
        // SAFETY: the new fake queue carries one reference, which `adopt`
        // takes.
        let queue =
            unsafe { Owned::adopt(FakeQueue::create(log, "queue").as_ptr()) }.expect("non-null");
        let mut table = Table::new((DEVICE, TableId(0)), LIMITS);
        let image = texture(log, "texture");
        add_texture(&mut table, &image, WHOLE);
        add_view(
            &mut table,
            &image,
            &view(log, "view"),
            (WHOLE, Access::ReadOnly),
        );
        let views = SubmittedViews::default();
        for _ in 0..2 {
            views.keep(&attached(&[&table]), &queue);
        }
        (queue, views)
    }

    /// Returns the waits and the frees of `log` without those of textures.
    fn waits_and_frees(log: &Log) -> Vec<Event> {
        let freed = Event::freed("texture");
        log.events()
            .into_iter()
            .filter(|event| matches!(event, Event::Freed { .. } | Event::Call { .. }))
            .filter(|event| *event != freed)
            .collect()
    }

    #[test]
    fn a_device_keeps_each_submitted_view_until_a_wait() {
        let log = Log::new();
        let (queue, views) = submitted(&log);
        assert_eq!(waits_and_frees(&log), []);
        views.release();
        assert_eq!(waits_and_frees(&log), [Event::freed("view")]);
        drop(views);
        drop(queue);
        assert_eq!(
            waits_and_frees(&log),
            [Event::freed("view"), Event::freed("queue")]
        );
    }

    #[test]
    fn the_end_of_a_device_waits_before_it_frees_the_views_and_leaks_them_after_a_failure() {
        let log = Log::new();
        let (queue, views) = submitted(&log);
        drop(views);
        assert_eq!(
            waits_and_frees(&log),
            [Event::call("queue", "waitOnHost"), Event::freed("view")]
        );
        drop(queue);

        let log = Log::new();
        let (queue, views) = submitted(&log);
        FakeQueue::answer_waits_with_failure(queue.as_non_null());
        let leaked = views
            .views
            .borrow()
            .values()
            .map(Owned::as_non_null)
            .collect::<Vec<_>>();
        drop(views);
        assert_eq!(waits_and_frees(&log), [Event::call("queue", "waitOnHost")]);
        for view in leaked {
            // SAFETY: the failed wait leaked the one reference to the view,
            // which this takes over.
            drop(unsafe { Owned::adopt(view.as_ptr()) });
        }
        // SAFETY: the failed wait leaked one reference to the queue, which this
        // takes over, and `queue` holds another one.
        drop(unsafe { Owned::adopt(queue.as_ptr()) });
    }

    fn range(mips: [u32; 2], layers: [u32; 2]) -> Subresources {
        Subresources {
            mip: mips[0],
            mip_count: mips[1],
            layer: layers[0],
            layer_count: layers[1],
        }
    }

    #[test]
    fn a_pass_refuses_a_target_whose_subresources_an_entry_covers() {
        let log = Log::new();
        let (image, other) = (texture(&log, "texture"), texture(&log, "other"));
        let mut table = Table::new((DEVICE, TableId(0)), LIMITS);
        add_texture(&mut table, &image, range([0, 2], [0, 2]));
        let attachments = attached(&[&table]);
        let operation = Operation::BeginRenderPass;
        attachments
            .check_targets(&[(other.as_non_null(), WHOLE)], operation)
            .expect("no entry is the target");
        for written in [range([2, 1], [0, 1]), range([0, 1], [2, 1])] {
            attachments
                .check_targets(&[(image.as_non_null(), written)], operation)
                .expect("the entry covers other subresources");
        }
        assert_error(
            attachments.check_targets(
                &[
                    (other.as_non_null(), WHOLE),
                    (image.as_non_null(), range([1, 1], [1, 4])),
                ],
                operation,
            ),
            operation,
            ErrorKind::InvalidArgument,
            "the mip level 1 of the layer 1 of a texture that is an entry",
        );
    }

    #[test]
    fn a_use_of_a_buffer_outside_a_table_agrees_with_its_entry_only_when_both_read() {
        let log = Log::new();
        let operation = Operation::SetBuffer;
        let raw = buffer(&log, "buffer");
        for (entry, used, allowed) in [
            (Access::ReadOnly, Access::ReadOnly, true),
            (Access::ReadOnly, Access::ReadWrite, false),
            (Access::ReadWrite, Access::ReadOnly, false),
            (Access::ReadWrite, Access::ReadWrite, false),
        ] {
            let (attachments, _) = Attachments::of_buffer(raw.clone(), entry);
            let result = attachments.check_buffer(raw.as_non_null(), used, "the buffer", operation);
            assert_eq!(result.is_ok(), allowed, "{entry:?} {used:?}");
            attachments
                .check_buffer(
                    NonNull::dangling(),
                    Access::ReadWrite,
                    "the buffer",
                    operation,
                )
                .expect("no entry is that buffer");
        }
    }

    #[test]
    fn two_tables_hold_one_buffer_only_with_the_same_access() {
        let log = Log::new();
        let raw = buffer(&log, "buffer");
        let table = |number, access| {
            let mut table = Table::new((DEVICE, TableId(number)), LIMITS);
            add_buffer(&mut table, raw.clone(), access, 1).expect("it joins");
            table
        };
        let operation = Operation::BeginComputePass;
        for access in [Access::ReadOnly, Access::ReadWrite] {
            attached(&[&table(0, access), &table(1, access)])
                .check_entries(operation)
                .expect("both tables need one state");
            assert_error(
                attached(&[&table(0, access), &table(1, access.other())]).check_entries(operation),
                operation,
                ErrorKind::InvalidArgument,
                "one attached resource table holds a buffer as a read-only entry",
            );
        }
    }

    #[test]
    fn only_a_pipeline_that_reads_the_heap_needs_a_table_and_its_structures() {
        let log = Log::new();
        let textures = TextureRecord::default();
        let recording = RefCell::new(Recording::default());
        let compute = |ray_queries| Pass::Compute {
            recording: &recording,
            ray_queries,
        };
        let render = Pass::Render {
            textures: &textures,
            recording: &recording,
        };
        let rays = Pass::RayTracing {
            recording: &recording,
            flags: RayTracingPipelineFlags::empty(),
        };
        let passes = [
            (compute(false), Operation::Dispatch),
            (compute(true), Operation::Dispatch),
            (render, Operation::Draw),
            (rays, Operation::DispatchRays),
        ];
        for (pass, operation) in passes {
            check_heap_use(HeapUse::None, pass, operation).expect("it needs no table");
            assert_error(
                check_heap_use(HeapUse::Reads, pass, operation),
                operation,
                ErrorKind::InvalidArgument,
                "no resource table is attached",
            );
        }
        let mut table = Table::new((DEVICE, TableId(0)), LIMITS);
        recording.borrow_mut().attachments_mut().attach(&table);
        for (pass, operation) in passes {
            check_heap_use(HeapUse::Reads, pass, operation).expect("a table is attached");
        }
        add_structure(&mut table, &structure(&log, "scene"), 16);
        recording.borrow_mut().attachments_mut().attach(&table);
        for (pass, operation) in passes {
            check_heap_use(HeapUse::None, pass, operation).expect("it reads no entry");
        }
        for (pass, operation) in [passes[1], passes[3]] {
            check_heap_use(HeapUse::Reads, pass, operation).expect("the pass traces rays");
        }
        assert_error(
            check_heap_use(HeapUse::Reads, compute(false), Operation::Dispatch),
            Operation::Dispatch,
            ErrorKind::Unsupported,
            "RayQuery",
        );
        assert_error(
            check_heap_use(HeapUse::Reads, render, Operation::Draw),
            Operation::Draw,
            ErrorKind::InvalidArgument,
            "cannot trace",
        );
    }

    #[test]
    fn a_parameter_takes_a_handle_of_its_kind_shape_and_numbers_only() {
        let log = Log::new();
        let operation = Operation::SetDescriptorHandle;
        let mut table = Table::new((DEVICE, TableId(0)), LIMITS);
        let handle = add_texture(&mut table, &texture(&log, "texture"), WHOLE);
        let of = |kind, texture| HandleType::Resource { kind, texture };
        let declared = TextureType {
            dimension: Some(TextureDimension::D2),
            kind: Some(TexelKind::Float),
            ..TextureType::UNKNOWN
        };
        let kind = DescriptorHandleKind::Texture;
        handle
            .check_type(of(kind, Some(declared)), "`t`", operation)
            .expect("the parameter takes the texture");
        handle
            .check_type(
                of(
                    kind,
                    Some(TextureType {
                        declared: Some(SlangImageFormat::SLANG_IMAGE_FORMAT_rgba8),
                        ..declared
                    }),
                ),
                "`t`",
                operation,
            )
            .expect("the texture has the declared format");
        for (declared, text) in [
            (HandleType::Other, "of a type that no resource table holds"),
            (
                of(DescriptorHandleKind::ReadWriteTexture, Some(declared)),
                "`t` takes the handle of a read-write texture, and the handle is one of a read-only texture",
            ),
            (
                of(
                    kind,
                    Some(TextureType {
                        dimension: Some(TextureDimension::Cube),
                        ..declared
                    }),
                ),
                "of the shape Cube, and the texture has the shape D2",
            ),
            (
                of(
                    kind,
                    Some(TextureType {
                        dimension: None,
                        ..declared
                    }),
                ),
                "of a shape that this crate does not create",
            ),
            (
                of(
                    kind,
                    Some(TextureType {
                        kind: Some(TexelKind::Uint),
                        ..declared
                    }),
                ),
                "are unsigned integers, and a shader reads the format Rgba8Unorm as floating-point numbers",
            ),
            (
                of(
                    kind,
                    Some(TextureType {
                        kind: None,
                        ..declared
                    }),
                ),
                "neither floating-point numbers of 16 or 32 bits nor integers of 32 bits",
            ),
            (
                of(
                    kind,
                    Some(TextureType {
                        declared: Some(SlangImageFormat::SLANG_IMAGE_FORMAT_r8),
                        ..declared
                    }),
                ),
                "another format than the format Rgba8Unorm",
            ),
        ] {
            assert_error(
                handle.check_type(declared, "`t`", operation),
                operation,
                ErrorKind::InvalidArgument,
                text,
            );
        }
    }
}
