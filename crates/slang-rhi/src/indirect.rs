use std::collections::HashSet;
use std::ptr::NonNull;

use slang_rhi_sys::{BufferOffsetPair, IBuffer, IDevice};

use crate::buffer::{BufferUsage, Region, check_range, check_region};
use crate::error::{Error, Operation, Result};

/// The arguments of a dispatch that the device reads from a buffer, as
/// [`ComputePassEncoder::dispatch_indirect`](crate::ComputePassEncoder::dispatch_indirect)
/// describes.
///
/// A shader writes them as three `uint` values, for the x, y, and z axis.
///
/// # Examples
///
/// ```
/// use slang_rhi::DispatchArguments;
///
/// let arguments = DispatchArguments {
///     thread_groups: [8, 4, 1],
/// };
/// assert_eq!(arguments.to_bytes()[4..8], 4_u32.to_ne_bytes());
/// ```
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_structs,
    reason = "a program builds the arguments with a struct literal, and the graphics APIs fix their fields"
)]
pub struct DispatchArguments {
    /// The number of thread groups along the x, y, and z axis.
    pub thread_groups: [u32; 3],
}

impl DispatchArguments {
    /// Returns the bytes of the arguments as the device reads them.
    ///
    /// # Examples
    ///
    /// See the example of [`DispatchArguments`].
    #[must_use]
    pub fn to_bytes(self) -> [u8; 12] {
        let mut bytes = [0; 12];
        write_fields(&mut bytes, &self.thread_groups.map(u32::to_ne_bytes));
        bytes
    }
}

/// The arguments of a draw without indices that the device reads from a
/// buffer, as
/// [`RenderPassEncoder::draw_indirect`](crate::RenderPassEncoder::draw_indirect)
/// describes.
///
/// A shader writes them as four `uint` values in the order of the fields.
///
/// # Examples
///
/// ```
/// use slang_rhi::DrawArguments;
///
/// let arguments = DrawArguments {
///     vertex_count_per_instance: 3,
///     instance_count: 1,
///     ..DrawArguments::default()
/// };
/// assert_eq!(arguments.to_bytes()[..4], 3_u32.to_ne_bytes());
/// ```
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_structs,
    reason = "a program builds the arguments with a struct literal, and the graphics APIs fix their fields"
)]
pub struct DrawArguments {
    /// The number of vertices of each instance.
    pub vertex_count_per_instance: u32,
    /// The number of instances.
    pub instance_count: u32,
    /// The first vertex of each instance in the vertex buffers.
    pub start_vertex_location: u32,
    /// The first instance, which has to be 0.
    pub start_instance_location: u32,
}

impl DrawArguments {
    /// Returns the bytes of the arguments as the device reads them.
    ///
    /// # Examples
    ///
    /// See the example of [`DrawArguments`].
    #[must_use]
    pub fn to_bytes(self) -> [u8; 16] {
        let mut bytes = [0; 16];
        write_fields(
            &mut bytes,
            &[
                self.vertex_count_per_instance.to_ne_bytes(),
                self.instance_count.to_ne_bytes(),
                self.start_vertex_location.to_ne_bytes(),
                self.start_instance_location.to_ne_bytes(),
            ],
        );
        bytes
    }
}

/// The arguments of a draw with indices that the device reads from a buffer,
/// as
/// [`RenderPassEncoder::draw_indexed_indirect`](crate::RenderPassEncoder::draw_indexed_indirect)
/// describes.
///
/// A shader writes them as five values of 32 bits in the order of the fields,
/// of which the fourth is an `int` and the others are `uint`.
///
/// # Examples
///
/// ```
/// use slang_rhi::DrawIndexedArguments;
///
/// let arguments = DrawIndexedArguments {
///     index_count_per_instance: 6,
///     instance_count: 1,
///     base_vertex_location: -4,
///     ..DrawIndexedArguments::default()
/// };
/// assert_eq!(arguments.to_bytes()[12..16], (-4_i32).to_ne_bytes());
/// ```
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_structs,
    reason = "a program builds the arguments with a struct literal, and the graphics APIs fix their fields"
)]
pub struct DrawIndexedArguments {
    /// The number of indices of each instance.
    pub index_count_per_instance: u32,
    /// The number of instances.
    pub instance_count: u32,
    /// The first index of each instance in the index buffer.
    pub start_index_location: u32,
    /// The value that the device adds to each index.
    pub base_vertex_location: i32,
    /// The first instance, which has to be 0.
    pub start_instance_location: u32,
}

impl DrawIndexedArguments {
    /// Returns the bytes of the arguments as the device reads them.
    ///
    /// # Examples
    ///
    /// See the example of [`DrawIndexedArguments`].
    #[must_use]
    pub fn to_bytes(self) -> [u8; 20] {
        let mut bytes = [0; 20];
        write_fields(
            &mut bytes,
            &[
                self.index_count_per_instance.to_ne_bytes(),
                self.instance_count.to_ne_bytes(),
                self.start_index_location.to_ne_bytes(),
                self.base_vertex_location.to_ne_bytes(),
                self.start_instance_location.to_ne_bytes(),
            ],
        );
        bytes
    }
}

/// The promise of a program that the arguments of an indirect command are
/// valid when the device reads them, and that no shader uses their buffer in a
/// way that [`IndirectPromise::new`] rules out.
///
/// slang-rhi and this crate cannot check the arguments, because the device can
/// write them after any check has run. Invalid ones are undefined behaviour,
/// so [`IndirectPromise::new`] is unsafe and every indirect command takes a
/// promise:
///
/// - [`ComputePassEncoder::dispatch_indirect`](crate::ComputePassEncoder::dispatch_indirect)
/// - [`RenderPassEncoder::draw_indirect`](crate::RenderPassEncoder::draw_indirect)
/// - [`RenderPassEncoder::draw_indexed_indirect`](crate::RenderPassEncoder::draw_indexed_indirect)
///
/// # Examples
///
/// This function dispatches with arguments that its caller vouches for:
///
/// ```
/// use slang_rhi::{Buffer, ComputePassEncoder, IndirectPromise};
///
/// /// # Safety
/// ///
/// /// `arguments` holds valid arguments of a dispatch when the device reads
/// /// them, and the shader that is bound in `pass` does not use the buffer.
/// /// Breaking either is undefined behaviour.
/// unsafe fn dispatch(
///     pass: &mut ComputePassEncoder<'_>,
///     arguments: &Buffer,
/// ) -> slang_rhi::Result<()> {
///     // SAFETY: the caller guarantees that the arguments are valid and that
///     // the shader does not use their buffer, and the promise goes to no other
///     // command.
///     let promise = unsafe { IndirectPromise::new() };
///     pass.dispatch_indirect(arguments, 0, promise)
/// }
/// # let _ = dispatch;
/// ```
#[derive(Clone, Copy, Debug)]
pub struct IndirectPromise(());

impl IndirectPromise {
    /// Makes the promise for every command that receives the value or a copy
    /// of it.
    ///
    /// # Examples
    ///
    /// See the example of [`IndirectPromise`].
    ///
    /// # Safety
    ///
    /// These conditions hold for each such command. Those on the arguments hold
    /// at the time when the device reads them:
    ///
    /// - For a dispatch, the number of thread groups along each axis is at most
    ///   that of
    ///   [`DeviceInfo::max_compute_dispatch_thread_groups`](crate::DeviceInfo::max_compute_dispatch_thread_groups).
    ///   When that method returns `None`, the limit of the graphics API
    ///   applies.
    /// - For a dispatch, its shader neither reads nor writes the argument
    ///   buffer, through a parameter, an address, or a handle. slang-rhi moves the buffer
    ///   into the state for arguments before the dispatch, so its next barrier
    ///   does not cover an access of the shader. That is a data race on Vulkan
    ///   and a wrong resource state on Direct3D 12.
    /// - For a draw, `start_instance_location` is 0.
    /// - For a draw, the vertices of each stream, the instances, and the
    ///   indices that the arguments name lie inside the buffers that are set in
    ///   the pass.
    /// - For a draw, no shader of the same render pass reads or writes the
    ///   argument buffer, through a parameter, an address, or a handle.
    ///
    /// Breaking any of these is undefined behaviour.
    #[must_use]
    pub const unsafe fn new() -> Self {
        Self(())
    }
}

/// Writes the bytes of each field of `fields` into `out`, one after the other.
fn write_fields(out: &mut [u8], fields: &[[u8; 4]]) {
    for (out, field) in out.as_chunks_mut::<4>().0.iter_mut().zip(fields) {
        *out = *field;
    }
}

/// An indirect command, which decides the arguments that it reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Dispatch,
    Draw(DrawKind),
}

/// Whether an indirect draw reads indices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DrawKind {
    Vertices,
    Indices,
}

impl Command {
    /// Returns the operation that an error of the command reports.
    pub(crate) fn operation(self) -> Operation {
        match self {
            Self::Dispatch => Operation::DispatchIndirect,
            Self::Draw(DrawKind::Vertices) => Operation::DrawIndirect,
            Self::Draw(DrawKind::Indices) => Operation::DrawIndexedIndirect,
        }
    }

    /// Returns the size in bytes of the arguments of the command.
    fn size(self) -> usize {
        match self {
            Self::Dispatch => size_of::<DispatchArguments>(),
            Self::Draw(DrawKind::Vertices) => size_of::<DrawArguments>(),
            Self::Draw(DrawKind::Indices) => size_of::<DrawIndexedArguments>(),
        }
    }
}

/// Checks that the arguments of `command` lie at `offset` of the buffer of
/// `region`, that the buffer belongs to `device` and has the use of arguments,
/// and returns the offset as the type of slang-rhi.
pub(crate) fn check_arguments(
    region: &Region,
    device: NonNull<IDevice>,
    offset: u64,
    command: Command,
) -> Result<usize> {
    let operation = command.operation();
    check_region(
        region,
        device,
        BufferUsage::INDIRECT_ARGUMENT,
        "the argument buffer",
        operation,
    )?;
    if !offset.is_multiple_of(4) {
        return Err(Error::invalid(
            operation,
            format!("the offset {offset} of the arguments is not a multiple of 4"),
        ));
    }
    check_range(offset, command.size(), region.size, operation)
}

/// The buffers that the draws of one render pass have used, as vertex or index
/// buffers and as argument buffers.
///
/// slang-rhi moves each buffer of a pass into the state of its use before the
/// pass, and again at an indirect draw. A buffer with two uses would change its
/// state inside the pass, which Vulkan forbids. The pointers are only compared.
/// slang-rhi keeps a reference to each of the buffers until the command buffer
/// completes, so no other buffer has the same address during the pass.
#[derive(Debug, Default)]
pub(crate) struct PassUses {
    inputs: HashSet<NonNull<IBuffer>>,
    arguments: HashSet<NonNull<IBuffer>>,
}

impl PassUses {
    /// Checks that a draw with the vertex and index buffers `inputs` and the
    /// argument buffer `argument` gives no buffer of the pass both uses, and
    /// adds its buffers. An error reports `operation`.
    pub(crate) fn add(
        &mut self,
        mut inputs: impl Iterator<Item = NonNull<IBuffer>> + Clone,
        argument: Option<NonNull<IBuffer>>,
        operation: Operation,
    ) -> Result<()> {
        let argument_is_input = argument.is_some_and(|argument| {
            self.inputs.contains(&argument) || inputs.clone().any(|input| input == argument)
        });
        let new_inputs = inputs.clone();
        if argument_is_input || inputs.any(|input| self.arguments.contains(&input)) {
            return Err(Error::invalid(
                operation,
                "a buffer is both an argument buffer and a vertex or index buffer of the pass",
            ));
        }
        self.inputs.extend(new_inputs);
        self.arguments.extend(argument);
        Ok(())
    }
}

/// Returns the place at `offset` of the buffer `arguments` as slang-rhi reads
/// it, on the promise that the arguments there are valid.
pub(crate) fn argument_pair(
    arguments: NonNull<IBuffer>,
    offset: usize,
    IndirectPromise(()): IndirectPromise,
) -> BufferOffsetPair {
    BufferOffsetPair {
        buffer: arguments.as_ptr(),
        offset,
    }
}

#[cfg(test)]
mod tests {
    use std::mem::offset_of;
    use std::ptr::NonNull;

    use slang_rhi_sys::{
        IBuffer, IDevice, IndirectDispatchArguments, IndirectDrawArguments,
        IndirectDrawIndexedArguments,
    };

    use super::{
        Command, DispatchArguments, DrawArguments, DrawIndexedArguments, DrawKind, IndirectPromise,
        PassUses, check_arguments,
    };
    use crate::ErrorKind;
    use crate::buffer::{BufferUsage, MemoryType, Region};
    use crate::error::Operation;

    fn assert_send_sync<T: Send + Sync + 'static>() {}

    #[test]
    fn the_argument_types_are_send_and_sync() {
        assert_send_sync::<DispatchArguments>();
        assert_send_sync::<DrawArguments>();
        assert_send_sync::<DrawIndexedArguments>();
        assert_send_sync::<IndirectPromise>();
    }

    #[test]
    fn each_command_reads_arguments_of_the_native_size() {
        for (command, size) in [
            (Command::Dispatch, size_of::<IndirectDispatchArguments>()),
            (
                Command::Draw(DrawKind::Vertices),
                size_of::<IndirectDrawArguments>(),
            ),
            (
                Command::Draw(DrawKind::Indices),
                size_of::<IndirectDrawIndexedArguments>(),
            ),
        ] {
            assert_eq!(command.size(), size, "{command:?}");
        }
        assert_eq!(
            offset_of!(DrawIndexedArguments, base_vertex_location),
            offset_of!(IndirectDrawIndexedArguments, baseVertexLocation)
        );
    }

    /// Returns the bytes of `words`, one after the other.
    fn joined(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|word| word.to_ne_bytes()).collect()
    }

    #[test]
    fn to_bytes_writes_each_field_in_its_order() {
        let dispatch = DispatchArguments {
            thread_groups: [1, 2, 3],
        };
        assert_eq!(dispatch.to_bytes().to_vec(), joined(&[1, 2, 3]));
        let draw = DrawArguments {
            vertex_count_per_instance: 1,
            instance_count: 2,
            start_vertex_location: 3,
            start_instance_location: 4,
        };
        assert_eq!(draw.to_bytes().to_vec(), joined(&[1, 2, 3, 4]));
        let indexed = DrawIndexedArguments {
            index_count_per_instance: 1,
            instance_count: 2,
            start_index_location: 3,
            base_vertex_location: -1,
            start_instance_location: 5,
        };
        assert_eq!(indexed.to_bytes().to_vec(), joined(&[1, 2, 3, u32::MAX, 5]));
    }

    fn device(address: usize) -> NonNull<IDevice> {
        NonNull::new(std::ptr::without_provenance_mut(address)).expect("non-zero")
    }

    fn region(address: usize, usage: BufferUsage) -> Region {
        Region {
            device: device(address),
            size: 32,
            usage,
            memory: MemoryType::DeviceLocal,
        }
    }

    #[test]
    fn check_arguments_accepts_the_last_offset_that_leaves_room_for_the_command() {
        let region = region(8, BufferUsage::INDIRECT_ARGUMENT);
        for (command, last) in [
            (Command::Dispatch, 20),
            (Command::Draw(DrawKind::Vertices), 16),
            (Command::Draw(DrawKind::Indices), 12),
        ] {
            for offset in [0, last] {
                let native =
                    check_arguments(&region, device(8), offset, command).expect("the range fits");
                assert_eq!(u64::try_from(native).ok(), Some(offset));
            }
            let error = check_arguments(&region, device(8), last + 4, command)
                .expect_err("the range ends past the buffer");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), command.operation());
        }
    }

    #[test]
    fn check_arguments_requires_the_device_the_use_and_an_aligned_offset() {
        let valid = region(8, BufferUsage::INDIRECT_ARGUMENT);
        for (region, offset, reason) in [
            (
                region(16, BufferUsage::INDIRECT_ARGUMENT),
                0,
                "the argument buffer belongs to another device",
            ),
            (
                region(8, BufferUsage::UNORDERED_ACCESS),
                0,
                "the argument buffer does not have the use INDIRECT_ARGUMENT",
            ),
            (
                valid,
                2,
                "the offset 2 of the arguments is not a multiple of 4",
            ),
            (
                valid,
                u64::MAX - 3,
                "12 bytes at the offset 18446744073709551612 do not fit the 32 bytes of the buffer",
            ),
        ] {
            let error =
                check_arguments(&region, device(8), offset, Command::Dispatch).expect_err(reason);
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::DispatchIndirect);
            assert!(error.to_string().ends_with(reason), "{error}");
        }
    }

    fn buffer(address: usize) -> NonNull<IBuffer> {
        NonNull::new(std::ptr::without_provenance_mut(address)).expect("non-zero")
    }

    #[test]
    fn a_buffer_has_one_use_in_all_the_draws_of_a_pass() {
        let [vertices, indices, arguments, other] = [8, 16, 24, 32].map(buffer);
        let mut uses = PassUses::default();
        for argument in [None, Some(arguments), Some(arguments)] {
            uses.add([vertices, indices].into_iter(), argument, Operation::Draw)
                .expect("each buffer has one use");
        }
        for (input, argument, operation) in [
            (None, Some(vertices), Operation::DrawIndirect),
            (None, Some(indices), Operation::DrawIndexedIndirect),
            (Some(arguments), None, Operation::Draw),
            (Some(other), Some(other), Operation::DrawIndirect),
        ] {
            let error = uses
                .add(input.into_iter(), argument, operation)
                .expect_err("two uses");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), operation);
        }
        uses.add([other].into_iter(), None, Operation::Draw)
            .expect("a refused draw adds no use");
    }
}
