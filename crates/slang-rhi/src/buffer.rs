use std::ffi::c_void;
use std::ptr::{self, NonNull};

use slang_rhi_sys::{Capability, IBuffer, IDevice};

use crate::buffer_handles::{Contents, HandleRecord};
use crate::device::{Device, DeviceType, has_capability};
use crate::error::{self, Error, Operation, Result, check_device};
use crate::guard;
use crate::owned::Owned;
use crate::resource_table::DescriptorHandle;

bitflags::bitflags! {
    /// The ways in which a buffer is used, which a caller combines with `|`.
    ///
    /// slang-rhi creates the buffer with the access that these uses need, and
    /// the crate checks each use of a buffer against them. A buffer needs at
    /// least one use. A buffer that a kernel writes, or whose address
    /// [`ShaderObject::set_buffer_address`](crate::ShaderObject::set_buffer_address)
    /// gives a shader, needs [`BufferUsage::UNORDERED_ACCESS`], a buffer that
    /// a kernel only reads needs [`BufferUsage::SHADER_RESOURCE`] or
    /// [`BufferUsage::UNORDERED_ACCESS`], and a buffer that
    /// [`Device::read_buffer`] reads needs [`BufferUsage::COPY_SOURCE`], a
    /// buffer that
    /// [`CommandEncoder::upload_buffer`](crate::CommandEncoder::upload_buffer)
    /// writes needs [`BufferUsage::COPY_DESTINATION`], and a buffer that a
    /// build of an acceleration structure reads needs
    /// [`BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT`].
    /// [`CommandEncoder::convert_cooperative_vector_matrices`](crate::CommandEncoder::convert_cooperative_vector_matrices)
    /// reads a buffer with [`BufferUsage::SHADER_RESOURCE`] and writes one
    /// with [`BufferUsage::UNORDERED_ACCESS`]. Initial data needs no use of
    /// its own. A buffer in [`MemoryType::Upload`] memory cannot have
    /// [`BufferUsage::UNORDERED_ACCESS`].
    ///
    /// Name each use that the buffer has instead of calling
    /// [`BufferUsage::all`]. Some uses need a feature of the device, a later
    /// version can add more of them, and [`Device::create_buffer`] refuses a
    /// buffer with a use that the device does not offer.
    ///
    /// # Examples
    ///
    /// ```
    /// use slang_rhi::BufferUsage;
    ///
    /// let usage = BufferUsage::UNORDERED_ACCESS | BufferUsage::COPY_SOURCE;
    /// assert!(usage.contains(BufferUsage::COPY_SOURCE));
    /// ```
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct BufferUsage: u32 {
        /// The buffer holds vertices of a draw.
        const VERTEX_BUFFER = 1;
        /// The buffer holds indices of a draw.
        const INDEX_BUFFER = 1 << 1;
        /// A shader reads the buffer.
        const SHADER_RESOURCE = 1 << 3;
        /// A shader reads and writes the buffer, such as a
        /// `RWStructuredBuffer` of a kernel.
        const UNORDERED_ACCESS = 1 << 4;
        /// The buffer holds the arguments of an indirect command, such as
        /// [`ComputePassEncoder::dispatch_indirect`](crate::ComputePassEncoder::dispatch_indirect).
        const INDIRECT_ARGUMENT = 1 << 5;
        /// The buffer is the source of a copy, such as that of
        /// [`Device::read_buffer`].
        const COPY_SOURCE = 1 << 6;
        /// The buffer is the destination of a copy, such as that of
        /// [`CommandEncoder::upload_buffer`](crate::CommandEncoder::upload_buffer).
        const COPY_DESTINATION = 1 << 7;
        /// A build of an acceleration structure reads the buffer, as the
        /// vertices, indices, boxes, or spheres of its geometry. Only a device that
        /// offers acceleration structures, as
        /// [`DeviceInfo::acceleration_structures`](crate::DeviceInfo::acceleration_structures)
        /// reports, creates a buffer with this use.
        const ACCELERATION_STRUCTURE_BUILD_INPUT = 1 << 9;
        /// A build of a [`Micromap`](crate::Micromap) reads the buffer. Only a
        /// device that offers opacity micromaps, as
        /// [`DeviceInfo::opacity_micromaps`](crate::DeviceInfo::opacity_micromaps)
        /// reports, creates a buffer with this use.
        const MICROMAP_BUILD_INPUT = 1 << 10;
    }
}

/// Where the memory of a buffer lives.
///
/// The enumeration is non-exhaustive, so a later version can add memory
/// types, and a `match` on it needs a wildcard arm.
///
/// # Examples
///
/// See the example of [`BufferDesc`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MemoryType {
    /// Memory of the device, which shaders read and write fastest.
    DeviceLocal,
    /// Memory that the program writes and the device reads. A shader cannot
    /// write a buffer in this memory, because Direct3D 12 allows no unordered
    /// access to it.
    Upload,
}

impl MemoryType {
    fn to_raw(self) -> slang_rhi_sys::MemoryType {
        match self {
            Self::DeviceLocal => slang_rhi_sys::MemoryType::DeviceLocal,
            Self::Upload => slang_rhi_sys::MemoryType::Upload,
        }
    }
}

/// The description of a buffer that [`Device::create_buffer`] creates.
///
/// # Examples
///
/// This example describes a buffer of four `float` values that a kernel
/// writes and the program reads back:
///
/// ```
/// use slang_rhi::{BufferDesc, BufferUsage, MemoryType};
///
/// let desc = BufferDesc::new(16, BufferUsage::UNORDERED_ACCESS | BufferUsage::COPY_SOURCE)
///     .with_element_size(4)
///     .with_memory_type(MemoryType::DeviceLocal);
/// # let _ = desc;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BufferDesc {
    size: u64,
    usage: BufferUsage,
    element_size: u32,
    memory: MemoryType,
}

impl BufferDesc {
    /// Creates the description of a buffer of `size` bytes with the uses
    /// `usage`, an element size of 0, and the memory type
    /// [`MemoryType::DeviceLocal`].
    ///
    /// # Examples
    ///
    /// See the example of [`BufferDesc`].
    #[must_use]
    pub fn new(size: u64, usage: BufferUsage) -> Self {
        Self {
            size,
            usage,
            element_size: 0,
            memory: MemoryType::DeviceLocal,
        }
    }

    /// Returns a copy with the size in bytes of one element, which a
    /// structured buffer of a shader reads, such as 4 for a buffer of
    /// `float`.
    ///
    /// # Examples
    ///
    /// See the example of [`BufferDesc`].
    #[must_use]
    pub fn with_element_size(self, element_size: u32) -> Self {
        Self {
            element_size,
            ..self
        }
    }

    /// Returns a copy with the memory type `memory_type`.
    ///
    /// # Examples
    ///
    /// See the example of [`BufferDesc`].
    #[must_use]
    pub fn with_memory_type(self, memory_type: MemoryType) -> Self {
        Self {
            memory: memory_type,
            ..self
        }
    }

    fn to_raw(self) -> Result<slang_rhi_sys::BufferDesc> {
        let usage = i32::try_from(self.usage.bits()).map_err(|_overflow| {
            Error::invalid(
                Operation::CreateBuffer,
                "the usage flags do not fit slang-rhi",
            )
        })?;
        Ok(slang_rhi_sys::BufferDesc {
            size: self.size,
            elementSize: self.element_size,
            memoryType: self.memory.to_raw(),
            usage: slang_rhi_sys::BufferUsage(usage),
            ..slang_rhi_sys::BufferDesc::default()
        })
    }
}

/// Checks that a description has a size and at least one use, no bit of a use
/// that this crate does not define, and no unordered access to memory that
/// the program maps.
fn check_desc(desc: &BufferDesc) -> Result<()> {
    if desc.size == 0 {
        return Err(Error::invalid(
            Operation::CreateBuffer,
            "the size of the buffer is 0",
        ));
    }
    if desc.usage.is_empty() {
        return Err(Error::invalid(
            Operation::CreateBuffer,
            "the buffer has no use",
        ));
    }
    let unknown = desc.usage.bits() & !BufferUsage::all().bits();
    if unknown != 0 {
        return Err(Error::invalid(
            Operation::CreateBuffer,
            format!("the uses of the buffer hold the unknown bits {unknown:#x}"),
        ));
    }
    if desc.memory != MemoryType::DeviceLocal && desc.usage.contains(BufferUsage::UNORDERED_ACCESS)
    {
        return Err(Error::invalid(
            Operation::CreateBuffer,
            format!(
                "a buffer in {:?} memory cannot have the use UNORDERED_ACCESS, because not every graphics API allows unordered access to that memory",
                desc.memory
            ),
        ));
    }
    Ok(())
}

/// Checks that a buffer with the uses `usage` needs no feature that the
/// device lacks, where `acceleration_structures` and `opacity_micromaps` say
/// whether it offers them, because the use of a build input maps to a usage
/// bit of an extension of Vulkan.
fn check_build_input(
    usage: BufferUsage,
    acceleration_structures: bool,
    opacity_micromaps: bool,
) -> Result<()> {
    if usage.contains(BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT) && !acceleration_structures {
        Err(Error::unsupported(
            Operation::CreateBuffer,
            "the use ACCELERATION_STRUCTURE_BUILD_INPUT needs acceleration structures, which the device does not offer",
        ))
    } else if usage.contains(BufferUsage::MICROMAP_BUILD_INPUT) && !opacity_micromaps {
        Err(Error::unsupported(
            Operation::CreateBuffer,
            "the use MICROMAP_BUILD_INPUT needs opacity micromaps, which the device does not offer",
        ))
    } else {
        Ok(())
    }
}

/// Checks that initial data of `len` bytes fills a buffer of `size` bytes.
fn check_initial(len: usize, size: u64) -> Result<()> {
    if u64::try_from(len).ok() == Some(size) {
        Ok(())
    } else {
        Err(Error::invalid(
            Operation::CreateBuffer,
            format!("the initial data has {len} bytes and the buffer {size}"),
        ))
    }
}

/// Checks that `len` bytes at `offset` lie inside a buffer of `size` bytes,
/// and returns the offset as the type of slang-rhi.
pub(crate) fn check_range(
    offset: u64,
    len: usize,
    size: u64,
    operation: Operation,
) -> Result<usize> {
    let end = u64::try_from(len)
        .ok()
        .and_then(|len| offset.checked_add(len));
    let offset_native = usize::try_from(offset).ok();
    match (end, offset_native) {
        (Some(end), Some(offset)) if end <= size => Ok(offset),
        _ => Err(Error::invalid(
            operation,
            format!("{len} bytes at the offset {offset} do not fit the {size} bytes of the buffer"),
        )),
    }
}

/// A buffer of a device, a block of memory that kernels read and write.
///
/// Create one with [`Device::create_buffer`], bind it to a kernel with
/// [`ShaderObject::set_buffer`](crate::ShaderObject::set_buffer), and read it
/// back with [`Device::read_buffer`]. A buffer holds its [`Device`], so the
/// device lives at least as long as the buffer.
///
/// [`Clone`] returns another handle to the same buffer, which adds a
/// reference to it in slang-rhi.
///
/// A buffer is neither [`Send`] nor [`Sync`], because slang-rhi documents no
/// rule for the use of its objects from several threads.
///
/// # Examples
///
/// See the example of [`Device::create_buffer`].
///
/// A buffer cannot move to another thread, so this example does not compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::Buffer>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::Buffer>();
/// ```
#[derive(Clone, Debug)]
pub struct Buffer {
    raw: Owned<IBuffer>,
    device: Device,
    size: u64,
    usage: BufferUsage,
    memory: MemoryType,
    handles: HandleRecord,
}

impl Buffer {
    /// Returns the size of the buffer in bytes.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_buffer`].
    #[must_use]
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Returns the uses of the buffer.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_buffer`].
    #[must_use]
    pub fn usage(&self) -> BufferUsage {
        self.usage
    }

    /// A buffer over the fake `raw`, of the size, the uses, and the memory
    /// `description`, which counts as one of `device`.
    #[cfg(all(test, feature = "cpu"))]
    pub(crate) fn of_raw(
        raw: Owned<IBuffer>,
        device: &Device,
        (size, usage, memory): (u64, BufferUsage, MemoryType),
    ) -> Self {
        Self {
            raw,
            device: device.clone(),
            size,
            usage,
            memory,
            handles: HandleRecord::default(),
        }
    }

    pub(crate) fn as_non_null(&self) -> NonNull<IBuffer> {
        self.raw.as_non_null()
    }

    /// Returns where the memory of the buffer lives.
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_buffer`].
    #[must_use]
    pub fn memory_type(&self) -> MemoryType {
        self.memory
    }

    /// Returns what the crate knows about the handles in the buffer.
    pub(crate) fn handles(&self) -> &HandleRecord {
        &self.handles
    }

    pub(crate) fn owned(&self) -> Owned<IBuffer> {
        self.raw.clone()
    }

    /// Returns the address of the buffer on its device for `operation`, which
    /// is 0 when slang-rhi has none for it, or an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported) when the
    /// device offers none.
    pub(crate) fn device_address(&self, operation: Operation) -> Result<u64> {
        check_offers_addresses(self.device_type(), operation, || {
            has_capability(self.device_ptr(), Capability::spvPhysicalStorageBufferEXT)
        })?;
        let raw = self.raw.as_ptr();
        Ok(guard::call("IBuffer::getDeviceAddress", || {
            // SAFETY: `raw` is live while `self` lives. Vulkan permits the
            // call only on a device with the feature `bufferDeviceAddress`,
            // which the check above requires, and for a buffer with the usage
            // of device addresses, which slang-rhi gives every buffer of such
            // a device.
            unsafe { IBuffer::getDeviceAddress(raw) }
        }))
    }

    pub(crate) fn device_type(&self) -> DeviceType {
        self.device.info().device_type()
    }

    pub(crate) fn device_ptr(&self) -> NonNull<IDevice> {
        self.device.as_non_null()
    }
}

/// What the checks read of a buffer.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Region {
    pub(crate) device: NonNull<IDevice>,
    pub(crate) size: u64,
    pub(crate) usage: BufferUsage,
    pub(crate) memory: MemoryType,
}

impl Region {
    pub(crate) fn of(buffer: &Buffer) -> Self {
        Self {
            device: buffer.device_ptr(),
            size: buffer.size(),
            usage: buffer.usage(),
            memory: buffer.memory_type(),
        }
    }
}

/// Checks that the buffer of `region`, which an error calls `what`, belongs
/// to `device` and has the use `needed`.
pub(crate) fn check_region(
    region: &Region,
    device: NonNull<IDevice>,
    needed: BufferUsage,
    what: &str,
    operation: Operation,
) -> Result<()> {
    check_device(region.device, device, what, operation)?;
    if region.usage.contains(needed) {
        Ok(())
    } else {
        Err(Error::invalid(
            operation,
            format!("{what} does not have the use {}", needed.0),
        ))
    }
}

/// Checks that a device of the type `device_type` offers the addresses of its
/// buffers, where `has_physical_storage` returns whether a Vulkan device has
/// the capability of physical storage buffers, which slang-rhi reports only
/// for a device with the feature `bufferDeviceAddress`.
fn check_offers_addresses(
    device_type: DeviceType,
    operation: Operation,
    has_physical_storage: impl FnOnce() -> bool,
) -> Result<()> {
    if device_type == DeviceType::Vulkan && !has_physical_storage() {
        return Err(Error::unsupported(
            operation,
            "the device does not offer the Vulkan feature `bufferDeviceAddress`",
        ));
    }
    Ok(())
}

impl Device {
    /// Creates a buffer with the description `desc`, filled with `initial`
    /// when it is given.
    ///
    /// # Examples
    ///
    /// This example creates a buffer of four `float` values and reads it
    /// back. It needs a GPU driver at run time, so it is compiled but not
    /// run:
    ///
    /// ```no_run
    /// use slang_rhi::slang_compiler::GlobalSession;
    /// use slang_rhi::{BufferDesc, BufferUsage, Device, DeviceDesc, MemoryType};
    ///
    /// let device = Device::new(&DeviceDesc::new(GlobalSession::new()?))?;
    /// let input: Vec<u8> = [1.0_f32, 2.0, 3.0, 4.0]
    ///     .iter()
    ///     .flat_map(|value| value.to_le_bytes())
    ///     .collect();
    /// let desc = BufferDesc::new(16, BufferUsage::SHADER_RESOURCE | BufferUsage::COPY_SOURCE);
    /// let buffer = device.create_buffer(&desc, Some(&input))?;
    /// let mut output = vec![0_u8; 16];
    /// device.read_buffer(&buffer, 0, &mut output)?;
    /// assert_eq!(output, input);
    /// assert_eq!(buffer.size(), 16);
    /// assert!(buffer.usage().contains(BufferUsage::COPY_SOURCE));
    /// assert_eq!(buffer.memory_type(), MemoryType::DeviceLocal);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the size of the description is 0,
    /// when its uses are empty or hold a bit that [`BufferUsage`] does not
    /// define, when its memory is [`MemoryType::Upload`] and its uses hold
    /// [`BufferUsage::UNORDERED_ACCESS`], or when `initial` is given and its
    /// length differs from the size of the description. Returns an error of
    /// kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, when the uses hold
    /// [`BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT`] and the device
    /// offers no acceleration structures, or
    /// [`BufferUsage::MICROMAP_BUILD_INPUT`] and the device offers no opacity
    /// micromaps. Returns the error that slang-rhi reports for the creation.
    pub fn create_buffer(&self, desc: &BufferDesc, initial: Option<&[u8]>) -> Result<Buffer> {
        self.create_buffer_of(desc, initial, HandleRecord::default())
    }

    /// Creates a buffer with the contents `data`, in which a shader reads
    /// handles of resource tables.
    ///
    /// The bytes of `data` are elements of `stride` bytes, such as the ones of
    /// a `StructuredBuffer<Material>` whose `Material` declares a
    /// `DescriptorHandle<Texture2D<float4>>`. Each of `handles` is a byte
    /// offset in `data` with the [`DescriptorHandle`] whose
    /// [`DescriptorHandle::to_bytes`] lie there. The crate keeps the handles,
    /// and a bind of the buffer checks that they are entries of the attached
    /// tables that suit the types that the shader declares, as
    /// [`ShaderObject::set_descriptor_handle`](crate::ShaderObject::set_descriptor_handle)
    /// states. A shader
    /// cannot read a handle from a buffer that this method or
    /// [`CommandEncoder::upload_buffer_with_handles`](crate::CommandEncoder::upload_buffer_with_handles)
    /// did not write, because a bind of such a buffer fails.
    ///
    /// The crate checks the handles at the offsets that Slang reports for the
    /// elements. Declare the buffer with the default or the scalar data layout, as
    /// [`CommandEncoder::attach_resource_table`](crate::CommandEncoder::attach_resource_table)
    /// states, because the offsets of the others are not those that the shader reads.
    ///
    /// The crate no longer knows the handles once the bind of a pipeline is
    /// recorded whose shaders can write the buffer, whether or not they do. Such a
    /// bind sets the buffer as a read-write parameter, gives a shader its address,
    /// or binds a pipeline that uses handles while the buffer is a read-write entry
    /// of an attached table. A later bind that reads handles from the buffer fails
    /// until a command buffer with a later upload of handles into the whole
    /// buffer is submitted. A bind also fails when its shaders can write a buffer
    /// from which they read handles, or from which an earlier bind of the same
    /// render pass does. In a compute or ray tracing pass, the second rule holds
    /// for a bind that gives its shaders the address of the buffer.
    ///
    /// # Examples
    ///
    /// See the example of [`ResourceTable`](crate::ResourceTable).
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when `data` does not have the size of
    /// the buffer, or when `handles` do not fit `data`:
    ///
    /// - `stride` is 0 or does not divide the length of `data`.
    /// - Two handles overlap, or one does not lie inside one element.
    /// - The bytes at an offset are not those of the handle.
    /// - The elements do not all hold handles at the same offsets.
    /// - A handle belongs to another device.
    ///
    /// Otherwise it fails as [`Device::create_buffer`] does.
    pub fn create_buffer_with_handles(
        &self,
        desc: &BufferDesc,
        data: &[u8],
        stride: u64,
        handles: &[(u64, DescriptorHandle)],
    ) -> Result<Buffer> {
        check_desc(desc)?;
        check_initial(data.len(), desc.size)?;
        let contents = Contents::new(
            self.id(),
            (0, data),
            stride,
            handles,
            Operation::CreateBuffer,
        )?;
        self.create_buffer_of(desc, Some(data), HandleRecord::new(contents))
    }

    /// Creates a buffer that starts with the handles of `handles`.
    fn create_buffer_of(
        &self,
        desc: &BufferDesc,
        initial: Option<&[u8]>,
        handles: HandleRecord,
    ) -> Result<Buffer> {
        check_desc(desc)?;
        check_build_input(
            desc.usage,
            self.info().acceleration_structures(),
            self.info().opacity_micromaps(),
        )?;
        if let Some(initial) = initial {
            check_initial(initial.len(), desc.size)?;
        }
        let raw_desc = desc.to_raw()?;
        let device = self.as_ptr();
        let data = initial.map_or(ptr::null(), |initial| initial.as_ptr().cast::<c_void>());
        let mut out: *mut IBuffer = ptr::null_mut();
        let result = guard::call("IDevice::createBuffer", || {
            // SAFETY: `device` is live while `self` lives, `raw_desc` is a live
            // descriptor, `data` is null or points to exactly the size of the
            // descriptor in bytes by the check above, which slang-rhi copies
            // before it returns, and `out` is a live out-pointer.
            unsafe { IDevice::createBuffer(device, &raw const raw_desc, data, &raw mut out) }
        });
        error::check(Operation::CreateBuffer, result, None)?;
        // SAFETY: the call succeeded, and slang-rhi returns the buffer with
        // one reference added for the caller.
        let raw =
            unsafe { Owned::adopt(out) }.ok_or_else(|| Error::null(Operation::CreateBuffer))?;
        Ok(Buffer {
            raw,
            device: self.clone(),
            size: desc.size,
            usage: desc.usage,
            memory: desc.memory,
            handles,
        })
    }

    /// Reads `out.len()` bytes of `buffer`, starting `offset` bytes into it,
    /// into `out`.
    ///
    /// The call waits until the device has finished the copy. The buffer
    /// needs the use [`BufferUsage::COPY_SOURCE`].
    ///
    /// # Examples
    ///
    /// See the example of [`Device::create_buffer`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when the buffer belongs to another
    /// device, when it does not have the use [`BufferUsage::COPY_SOURCE`], or
    /// when the range ends past the end of the buffer, and the error that
    /// slang-rhi reports for the read.
    pub fn read_buffer(&self, buffer: &Buffer, offset: u64, out: &mut [u8]) -> Result<()> {
        check_region(
            &Region::of(buffer),
            self.as_non_null(),
            BufferUsage::COPY_SOURCE,
            "the buffer",
            Operation::ReadBuffer,
        )?;
        let size = out.len();
        let offset = check_range(offset, size, buffer.size, Operation::ReadBuffer)?;
        let device = self.as_ptr();
        let raw = buffer.raw.as_ptr();
        let destination = out.as_mut_ptr().cast::<c_void>();
        let result = guard::call("IDevice::readBuffer", || {
            // SAFETY: `device` and `raw` are live while `self` and `buffer`
            // live, the buffer belongs to the device, the range lies inside
            // the buffer by the check above, and `destination` points to the
            // `size` writable bytes of `out`, which no other reference
            // reaches during the call.
            unsafe { IDevice::readBuffer(device, raw, offset, size, destination) }
        });
        error::check(Operation::ReadBuffer, result, None)
    }
}

#[cfg(test)]
mod tests {
    use std::ptr::NonNull;

    use slang_rhi_sys::IDevice;

    use super::{
        BufferDesc, BufferUsage, MemoryType, Region, check_build_input, check_desc, check_initial,
        check_offers_addresses, check_range, check_region,
    };
    use crate::device::DeviceType;
    use crate::error::Operation;
    use crate::{ErrorKind, ShaderOffset};

    fn assert_send_sync<T: Send + Sync + 'static>() {}

    #[test]
    fn the_value_types_of_buffers_and_offsets_are_send_and_sync() {
        assert_send_sync::<BufferDesc>();
        assert_send_sync::<BufferUsage>();
        assert_send_sync::<MemoryType>();
        assert_send_sync::<ShaderOffset>();
    }

    #[test]
    fn check_initial_accepts_only_the_exact_size() {
        check_initial(16, 16).expect("it fills the buffer");
        for (len, size) in [(15, 16), (17, 16), (0, 1)] {
            let error = check_initial(len, size).expect_err("it does not fill the buffer");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::CreateBuffer);
        }
    }

    #[test]
    fn check_desc_accepts_a_size_and_any_combination_of_defined_uses() {
        for usage in [
            BufferUsage::COPY_SOURCE,
            BufferUsage::all(),
            BufferUsage::UNORDERED_ACCESS | BufferUsage::COPY_SOURCE,
        ] {
            check_desc(&BufferDesc::new(4, usage)).expect("the description is valid");
        }
    }

    #[test]
    fn check_desc_rejects_a_size_of_zero_no_use_and_an_unknown_bit() {
        for desc in [
            BufferDesc::new(0, BufferUsage::UNORDERED_ACCESS),
            BufferDesc::new(4, BufferUsage::empty()),
            BufferDesc::new(4, BufferUsage::from_bits_retain(1 << 8)),
            BufferDesc::new(
                4,
                BufferUsage::UNORDERED_ACCESS | BufferUsage::from_bits_retain(1 << 31),
            ),
            BufferDesc::new(4, BufferUsage::UNORDERED_ACCESS).with_memory_type(MemoryType::Upload),
        ] {
            let error = check_desc(&desc).expect_err("the description is refused");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{desc:?}");
            assert_eq!(error.operation(), Operation::CreateBuffer);
        }
    }

    #[test]
    fn check_desc_accepts_read_only_uses_of_memory_that_the_program_maps() {
        check_desc(
            &BufferDesc::new(4, BufferUsage::SHADER_RESOURCE | BufferUsage::COPY_SOURCE)
                .with_memory_type(MemoryType::Upload),
        )
        .expect("the description is valid");
    }

    #[test]
    fn check_build_input_refuses_the_use_of_a_build_input_only_without_its_feature() {
        check_build_input(BufferUsage::all(), true, true).expect("the device offers both features");
        check_build_input(
            BufferUsage::all()
                - BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT
                - BufferUsage::MICROMAP_BUILD_INPUT,
            false,
            false,
        )
        .expect("no use needs either feature");
        for (usage, acceleration_structures, opacity_micromaps) in [
            (BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT, false, true),
            (BufferUsage::MICROMAP_BUILD_INPUT, true, false),
        ] {
            let error = check_build_input(
                usage | BufferUsage::SHADER_RESOURCE,
                acceleration_structures,
                opacity_micromaps,
            )
            .expect_err("the device lacks the feature");
            assert_eq!(error.kind(), ErrorKind::Unsupported);
            assert_eq!(error.operation(), Operation::CreateBuffer);
        }
    }

    #[test]
    fn check_region_requires_the_device_and_the_use() {
        let device = |address| {
            NonNull::<IDevice>::new(std::ptr::without_provenance_mut(address)).expect("non-zero")
        };
        let region = |address, usage| Region {
            device: device(address),
            size: 16,
            usage,
            memory: MemoryType::DeviceLocal,
        };
        let check = |region: &Region| {
            check_region(
                region,
                device(8),
                BufferUsage::VERTEX_BUFFER,
                "the buffer",
                Operation::SetVertexBuffers,
            )
        };
        check(&region(
            8,
            BufferUsage::VERTEX_BUFFER | BufferUsage::COPY_SOURCE,
        ))
        .expect("valid");
        for (region, reason) in [
            (
                region(16, BufferUsage::VERTEX_BUFFER),
                "the buffer belongs to another device",
            ),
            (
                region(8, BufferUsage::INDEX_BUFFER),
                "the buffer does not have the use VERTEX_BUFFER",
            ),
        ] {
            let error = check(&region).expect_err(reason);
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::SetVertexBuffers);
            assert!(error.to_string().ends_with(reason), "{error}");
        }
    }

    #[test]
    fn only_a_vulkan_device_without_physical_storage_offers_no_addresses() {
        let check = |device_type, physical_storage| {
            check_offers_addresses(device_type, Operation::SetBufferAddress, || {
                physical_storage
            })
        };
        check(DeviceType::Vulkan, true).expect("the device has the feature");
        for device_type in [DeviceType::Cuda, DeviceType::Cpu] {
            check(device_type, false).expect("the capability belongs to Vulkan");
        }
        let error = check(DeviceType::Vulkan, false).expect_err("the feature is missing");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert_eq!(error.operation(), Operation::SetBufferAddress);
        assert!(
            error.to_string().contains("`bufferDeviceAddress`"),
            "{error}"
        );
    }

    #[test]
    fn check_range_accepts_a_range_inside_the_buffer() {
        for (offset, len) in [(0, 16), (12, 4), (16, 0)] {
            let native = check_range(offset, len, 16, Operation::ReadBuffer).expect("inside");
            assert_eq!(u64::try_from(native).ok(), Some(offset));
        }
    }

    #[test]
    fn check_range_rejects_a_range_past_the_end_and_one_whose_end_overflows() {
        for (offset, len, size) in [(13, 4, 16), (0, 17, 16), (u64::MAX, 1, 16), (17, 0, 16)] {
            let error =
                check_range(offset, len, size, Operation::ReadBuffer).expect_err("it is refused");
            assert_eq!(
                error.kind(),
                ErrorKind::InvalidArgument,
                "{offset} {len} {size}"
            );
            assert_eq!(error.operation(), Operation::ReadBuffer);
        }
    }

    #[test]
    fn buffer_desc_converts_each_field_and_keeps_the_defaults_of_the_header() {
        let raw = BufferDesc::new(64, BufferUsage::UNORDERED_ACCESS | BufferUsage::COPY_SOURCE)
            .with_element_size(4)
            .with_memory_type(MemoryType::Upload)
            .to_raw()
            .expect("the flags fit");
        let default = slang_rhi_sys::BufferDesc::default();
        assert_eq!(raw.size, 64);
        assert_eq!(raw.elementSize, 4);
        assert_eq!(raw.memoryType, slang_rhi_sys::MemoryType::Upload);
        assert_eq!(
            raw.usage,
            slang_rhi_sys::BufferUsage(
                slang_rhi_sys::BufferUsage::UnorderedAccess.0
                    | slang_rhi_sys::BufferUsage::CopySource.0
            )
        );
        assert_eq!(raw.structType, default.structType);
        assert_eq!(raw.defaultState, default.defaultState);
        assert_eq!(raw.format, default.format);
        assert!(raw.label.is_null());
        assert!(raw.next.is_null());
    }

    #[test]
    fn each_usage_flag_has_the_value_of_the_header() {
        let pairs = [
            (
                BufferUsage::VERTEX_BUFFER,
                slang_rhi_sys::BufferUsage::VertexBuffer,
            ),
            (
                BufferUsage::INDEX_BUFFER,
                slang_rhi_sys::BufferUsage::IndexBuffer,
            ),
            (
                BufferUsage::SHADER_RESOURCE,
                slang_rhi_sys::BufferUsage::ShaderResource,
            ),
            (
                BufferUsage::UNORDERED_ACCESS,
                slang_rhi_sys::BufferUsage::UnorderedAccess,
            ),
            (
                BufferUsage::INDIRECT_ARGUMENT,
                slang_rhi_sys::BufferUsage::IndirectArgument,
            ),
            (
                BufferUsage::COPY_SOURCE,
                slang_rhi_sys::BufferUsage::CopySource,
            ),
            (
                BufferUsage::COPY_DESTINATION,
                slang_rhi_sys::BufferUsage::CopyDestination,
            ),
            (
                BufferUsage::ACCELERATION_STRUCTURE_BUILD_INPUT,
                slang_rhi_sys::BufferUsage::AccelerationStructureBuildInput,
            ),
            (
                BufferUsage::MICROMAP_BUILD_INPUT,
                slang_rhi_sys::BufferUsage::MicromapBuildInput,
            ),
        ];
        for (flag, raw) in pairs {
            assert_eq!(i32::try_from(flag.bits()).ok(), Some(raw.0), "{flag:?}");
        }
        assert_eq!(BufferUsage::all().bits().count_ones(), 9);
    }
}
