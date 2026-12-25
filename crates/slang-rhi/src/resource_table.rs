use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::NonNull;
use std::rc::Rc;

use slang_compiler_sys::SlangResult;
use slang_rhi_sys::{
    BufferRange, DescriptorHandleAccess, DescriptorHandleType, IAccelerationStructure, IBuffer,
    ICommandEncoder, ISampler, ITexture, ITextureView, ResourceState,
};

use crate::acceleration::{AccelerationStructure, Recording, Retained};
use crate::buffer::{Buffer, BufferUsage, Region, check_region};
use crate::buffer_handles::HandleRecord;
use crate::command::{CommandEncoder, record_global_barrier};
use crate::device::{Device, DeviceType};
use crate::error::{self, Error, ErrorKind, Operation, Result, check_device, check_feature};
use crate::format::Format;
use crate::guard;
use crate::owned::Owned;
use crate::sampler::Sampler;
use crate::shader_object::{Pass, TextureType};
use crate::texture::{Texture, TextureDimension, TextureUsage};
use crate::texture_access::Subresources;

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
    /// `DescriptorHandle<RWTexture2D<float4>>`. No method of [`ResourceTable`]
    /// issues a handle of this kind.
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DescriptorHandle {
    kind: DescriptorHandleKind,
    value: u64,
    /// The number of the table among those of its device.
    table: u64,
    /// The position of the entry in its table.
    index: usize,
    /// What the texture is, for a handle of a texture.
    texture: Option<Texels>,
    /// The address of the device.
    device: Address,
}

impl DescriptorHandle {
    /// Returns the number of the table and the position of the entry in it.
    pub(crate) fn entry(&self) -> (u64, usize) {
        (self.table, self.index)
    }

    /// Returns whether a table of the device at the address `device` issued
    /// the handle.
    pub(crate) fn belongs_to(&self, device: usize) -> bool {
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
        name: &str,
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    /// `operation` calls the parameter `name`, has the shape and the kind of
    /// elements of this one.
    fn check(self, declared: TextureType, name: &str, operation: Operation) -> Result<()> {
        if declared.dimension != Some(self.dimension) {
            return Err(Error::invalid(
                operation,
                match declared.dimension {
                    Some(dimension) => format!(
                        "the parameter {name} takes the handle of a texture of the shape {dimension:?}, and the texture has the shape {:?}",
                        self.dimension
                    ),
                    None => format!(
                        "the parameter {name} takes the handle of a texture of a shape that this crate does not create"
                    ),
                },
            ));
        }
        let kind = self.format.kind();
        if declared.kind != Some(kind) {
            return Err(Error::invalid(
                operation,
                match declared.kind {
                    Some(declared) => format!(
                        "the parameter {name} takes the handle of a texture whose elements are {}, and a shader reads the format {:?} as {}",
                        declared.phrase(),
                        self.format,
                        kind.phrase()
                    ),
                    None => format!(
                        "the parameter {name} takes the handle of a texture whose elements are neither floating-point numbers of 16 or 32 bits nor integers of 32 bits"
                    ),
                },
            ));
        }
        Ok(())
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
    /// A texture with the subresources that the entry covers.
    Texture(Owned<ITexture>, Subresources, Access),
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

    fn structures(&self) -> impl Iterator<Item = &Retained> {
        self.entries
            .iter()
            .filter_map(|(_, resource)| match resource {
                Resource::AccelerationStructure(structure) => Some(structure),
                Resource::Buffer(..) | Resource::Texture(..) | Resource::Sampler(_) => None,
            })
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
            table: Table::new(
                (address_of(self.as_non_null()), self.next_resource_table()),
                self.bindless_limits(),
            ),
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
        let operation = Operation::GetDescriptorHandle;
        check_device(
            texture.device_ptr(),
            self.device.as_non_null(),
            "the texture",
            operation,
        )?;
        if !texture.usage().contains(TextureUsage::SHADER_RESOURCE) {
            return Err(Error::invalid(
                operation,
                "the texture lacks the usage SHADER_RESOURCE",
            ));
        }
        let view = texture.default_view();
        self.table.add(
            (
                address_of(texture.as_non_null()),
                DescriptorHandleKind::Texture,
            ),
            Some(Texels::of(texture)),
            || Resource::Texture(texture.owned(), texture.subresources(), Access::ReadOnly),
            |out| {
                guard::call("ITextureView::getDescriptorHandle", || {
                    // SAFETY: the view is live while `texture` lives and
                    // belongs to a device that offers bindless resources,
                    // because only such a device creates a table. The texture
                    // has the use that a read needs by the check above, and
                    // `out` is a live out-pointer.
                    unsafe {
                        ITextureView::getDescriptorHandle(
                            view.as_ptr(),
                            Access::ReadOnly.to_raw(),
                            out,
                        )
                    }
                })
            },
        )
    }

    /// Adds a sampler, and returns its handle, for a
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
    /// the sampler belongs to another device. Returns an error of kind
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
    /// of a descriptor on Direct3D 12.
    ///
    /// The structure must be built by a submitted command buffer. A later
    /// build of the same structure keeps its handle, but a pass cannot follow
    /// that build in the same command encoder while the table is attached.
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
    /// none of its shaders can trace the structure. Returns an error of kind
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
                return Err(Error::failed(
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

/// The entries of a [`ResourceTable`] with what identifies them.
#[derive(Debug)]
struct Table {
    /// The number of the table among those of its device.
    number: u64,
    /// The address of the device.
    device: Address,
    limits: BindlessLimits,
    contents: Rc<Contents>,
}

impl Table {
    fn new((device, number): (Address, u64), limits: BindlessLimits) -> Self {
        Self {
            number,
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
            table: self.number,
            index: contents.entries.len(),
            texture,
            device: self.device,
        };
        contents.positions.insert(key, handle.index);
        contents.entries.push((handle, resource()));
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
                    "{detail}, and CommandQueue::wait_on_host can free those of dropped textures"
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
    /// The number of the table among those of its device.
    table: u64,
    contents: Rc<Contents>,
}

/// The tables that a command encoder holds, which its recording keeps until
/// the queue has received the command buffer.
#[derive(Clone, Debug, Default)]
pub(crate) struct Attachments(Vec<Attachment>);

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
            .0
            .iter_mut()
            .find(|attachment| attachment.table == table.number)
        {
            Some(attachment) => attachment.contents = contents,
            None => self.0.push(Attachment {
                table: table.number,
                contents,
            }),
        }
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
        if self.0.iter().any(holds) {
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
            .0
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
            .0
            .iter()
            .filter_map(|attachment| attachment.contents.buffer_access(buffer))
            .find(|entry| *entry == Access::ReadWrite || access == Access::ReadWrite);
        match conflict {
            None => Ok(()),
            Some(entry) => Err(Error::invalid(
                operation,
                format!(
                    "{what} is a {} entry of an attached resource table, and one pass cannot use it both ways",
                    entry.words()
                ),
            )),
        }
    }

    /// Checks that a draw or a dispatch of `operation` in `pass`, whose
    /// pipeline reads the bindless heap, has a table, and that the shaders of
    /// the pass can trace every acceleration structure of the tables.
    fn check_heap(&self, pass: Pass<'_>, operation: Operation) -> Result<()> {
        if self.0.is_empty() {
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
            | Pass::RayTracing(_) => Ok(()),
        }
    }

    fn entries(&self) -> impl Iterator<Item = &Resource> {
        self.0
            .iter()
            .flat_map(|attachment| &attachment.contents.entries)
            .map(|(_, resource)| resource)
    }

    fn structures(&self) -> impl Iterator<Item = &Retained> {
        self.0
            .iter()
            .flat_map(|attachment| attachment.contents.structures())
    }

    /// Checks that no two entries need one resource in two states.
    fn check_entries(&self, operation: Operation) -> Result<()> {
        let mut accesses: HashMap<Address, Access> = HashMap::new();
        for resource in self.entries() {
            if let Resource::Buffer(buffer, access, _) = resource {
                let used = *accesses
                    .entry(address_of(buffer.as_non_null()))
                    .or_insert(*access);
                if used != *access {
                    return Err(Error::invalid(
                        operation,
                        "one attached resource table holds a buffer as a read-only entry and another holds it as a read-write entry",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Checks that no entry covers the subresources of one of `targets`,
    /// which a pass writes.
    fn check_targets(
        &self,
        targets: &[(NonNull<ITexture>, Subresources)],
        operation: Operation,
    ) -> Result<()> {
        let covered = self.entries().find_map(|resource| match resource {
            Resource::Texture(texture, range, _) => targets
                .iter()
                .filter(|(target, _)| *target == texture.as_non_null())
                .find_map(|(_, written)| range.shared(*written)),
            Resource::Buffer(..) | Resource::Sampler(_) | Resource::AccelerationStructure(_) => {
                None
            }
        });
        match covered {
            None => Ok(()),
            Some((mip, layer)) => Err(Error::invalid(
                operation,
                format!(
                    "a target of the pass is the mip level {mip} of the layer {layer} of a texture that is an entry of an attached resource table"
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
            Resource::Texture(texture, range, access) => Some(Transition::Texture(
                texture.as_non_null(),
                *range,
                access.state(),
            )),
            Resource::Sampler(_) | Resource::AccelerationStructure(_) => None,
        })
    }
}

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
    let attachments = recording.attachments().clone();
    attachments.check_entries(operation)?;
    attachments.check_targets(targets, operation)?;
    let mut traced = false;
    for structure in attachments.structures() {
        recording.check_entry(structure, operation)?;
        traced = true;
    }
    for structure in attachments.structures() {
        recording.retain(structure.clone());
    }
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
    /// - A target of a render pass is an entry.
    /// - A parameter, a vertex buffer, or an index buffer is a buffer that is
    ///   a read-write entry.
    /// - A parameter that a shader writes is a buffer that is a read-only
    ///   entry.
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
    /// - It builds no handle from numbers, such as from the words of a
    ///   byte-address buffer, and writes none into a buffer from which a shader
    ///   reads handles.
    /// - It marks a handle that differs between the threads of one dispatch or
    ///   the pixels of one draw with `nonuniform`.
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
        let mut table = Table::new((0, 0), BindlessLimits::new());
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
    /// The address of the device of the table.
    pub(crate) const DEVICE: usize = 8;

    pub(crate) fn new(number: u64) -> Self {
        Self {
            table: Table::new((Self::DEVICE, number), BindlessLimits::new()),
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
        let raw = crate::fake::FakeBuffer::create(&self.log, "buffer");
        // SAFETY: the new fake buffer carries one reference, which `adopt`
        // takes.
        let buffer = unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null");
        self.table
            .add_buffer((buffer, record), Access::ReadOnly, |out| {
                out.value = value;
                SlangResult::SLANG_OK
            })
            .expect("the buffer joins the table")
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

    use slang_compiler_sys::SlangResult;
    use slang_rhi_sys::{ITexture, ResourceState};

    use super::{
        Access, Attachments, BindlessLimits, DescriptorHandle, DescriptorHandleKind, HandleType,
        HeapUse, Resource, Table, Texels, Transition, check_heap_use, prepare_pass,
    };
    use crate::ErrorKind;
    use crate::acceleration::{Recording, Retained};
    use crate::buffer_handles::HandleRecord;
    use crate::device::DeviceType;
    use crate::error::{Error, Operation};
    use crate::fake::{Event, FakeAccelerationStructure, FakeBuffer, FakeEncoder, Log};
    use crate::format::{Format, TexelKind};
    use crate::owned::Owned;
    use crate::shader_object::{Pass, TextureRecord, TextureType};
    use crate::texture::TextureDimension;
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
    /// The address that the tests give their device.
    const DEVICE: usize = 8;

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
            .add(
                (
                    super::address_of(texture.as_non_null()),
                    DescriptorHandleKind::Texture,
                ),
                Some(TEXELS),
                || Resource::Texture(texture.clone(), range, Access::ReadOnly),
                |out| {
                    out.value = 3;
                    SlangResult::SLANG_OK
                },
            )
            .expect("the texture joins the table")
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
        let mut table = Table::new((DEVICE, 0), LIMITS.with_buffers(5).with_samplers(9));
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
        let mut table = Table::new((DEVICE, 3), LIMITS);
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
        let mut table = Table::new((DEVICE, 0), LIMITS);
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
        assert_eq!(attachments.0.len(), 1);
        attachments
            .check_handle(&late, operation)
            .expect("the second call takes it");

        let mut other = Table::new((DEVICE, 1), LIMITS);
        let foreign =
            add_buffer(&mut other, buffer(&log, "foreign"), Access::ReadOnly, 1).expect("it joins");
        missing(&attachments, &foreign);
        missing(&Attachments::default(), &early);
        missing(&attachments, &DescriptorHandle { value: 9, ..early });
    }

    #[test]
    fn a_recording_keeps_the_entries_of_a_dropped_table_until_it_is_applied() {
        let log = Log::new();
        let mut table = Table::new((DEVICE, 0), LIMITS);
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
        let mut table = Table::new((DEVICE, 0), LIMITS);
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
        let mut scene = Table::new((DEVICE, 1), LIMITS);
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
        let mut table = Table::new((DEVICE, 0), LIMITS);
        add_texture(&mut table, &image, range);
        let transitions: Vec<Transition> = attached(&[&table]).transitions().collect();
        let [Transition::Texture(raw, covered, state)] = transitions[..] else {
            panic!("{transitions:?}");
        };
        assert_eq!(raw, image.as_non_null());
        assert_eq!(state, ResourceState::ShaderResource);
        assert_eq!(covered, range);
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
        let mut table = Table::new((DEVICE, 0), LIMITS);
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
            let mut table = Table::new((DEVICE, number), LIMITS);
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
        let rays = Pass::RayTracing(&recording);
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
        let mut table = Table::new((DEVICE, 0), LIMITS);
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
        let mut table = Table::new((DEVICE, 0), LIMITS);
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
