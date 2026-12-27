use std::borrow::Cow;
use std::fmt;

use slang_rhi::IndirectPromise;

use super::kernel;
use crate::__private::StructFieldType;
use crate::backend;
use crate::batch::Batch;
use crate::buffer::{Buffer, byte_count};
use crate::call::{self, Argument, Bound, Call, CallArgument, Plan, Read, Source, Subject};
use crate::draw::{self, BoundIndex, Draw, DrawPlan};
use crate::error::Result;
use crate::layout::{Access, Scalar};
use crate::marshal::{self, BufferElementType, Element};
use crate::resource_table::ResourceTable;

/// Where a command gets its counts.
#[derive(Clone, Copy)]
pub(super) enum Counts<'b, D> {
    /// The program gave them.
    Given(D),
    /// The device reads them from a buffer.
    Read(Arguments<'b>),
}

/// The place of the arguments of an indirect command, with the promise of the
/// program that they are valid.
#[derive(Clone, Copy)]
pub(super) struct Arguments<'b> {
    pub(super) buffer: &'b slang_rhi::Buffer,
    pub(super) offset: u64,
    pub(super) promise: IndirectPromise,
}

/// An indirect command, which decides the layout of its arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Dispatch,
    Draw,
    DrawIndexed,
}

impl Command {
    /// Returns the number of the 32-bit integers that the arguments hold.
    fn integers(self) -> usize {
        match self {
            Self::Dispatch => 3,
            Self::Draw => 4,
            Self::DrawIndexed => 5,
        }
    }
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Dispatch => "an indirect dispatch",
            Self::Draw => "an indirect draw",
            Self::DrawIndexed => "an indirect draw with indices",
        })
    }
}

impl Call<'_> {
    /// Adds the call to `batch`, to run the kernel in as many thread groups as
    /// the element `index` of `arguments` says when the call runs.
    ///
    /// An earlier command can write the arguments, so the GPU decides how much
    /// work the call does. The counts are thread groups, as
    /// [`Call::record_groups`] takes them, and not elements.
    ///
    /// The elements of `arguments` are [`DispatchArguments`](crate::DispatchArguments)
    /// or another type of 12 bytes that holds three 32-bit integers. slango
    /// cannot check their values, so the caller has to keep the contract of
    /// [`IndirectPromise::new`] for this call.
    ///
    /// Available only with the `rhi` feature.
    ///
    /// # Examples
    ///
    /// In this example, the kernel `cull` writes the arguments of the kernel
    /// `shade`. It is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Buffer, Device, DispatchArguments, IndirectPromise, Kernel, Result};
    ///
    /// /// # Safety
    /// ///
    /// /// `cull` writes a valid number of thread groups along each axis, and
    /// /// `shade` does not use the buffer of the arguments. Breaking this is
    /// /// undefined behaviour.
    /// unsafe fn cull_and_shade(
    ///     device: &Device,
    ///     cull: &Kernel,
    ///     shade: &Kernel,
    ///     visible: &Buffer<u32>,
    /// ) -> Result<()> {
    ///     let arguments = Buffer::<DispatchArguments>::zeroed(device, 1)?;
    ///     // SAFETY: the caller guarantees what `cull` writes and that `shade`
    ///     // does not use the arguments, and only this call gets the promise.
    ///     let promise = unsafe { IndirectPromise::new() };
    ///     let mut batch = device.batch()?;
    ///     cull.call()
    ///         .bind("arguments", &arguments)
    ///         .bind("visible", visible)
    ///         .record(&mut batch, [4096, 1, 1])?;
    ///     shade
    ///         .call()
    ///         .bind("visible", visible)
    ///         .record_indirect(&mut batch, &arguments, 0, promise)?;
    ///     batch.submit()?;
    ///     Ok(())
    /// }
    /// # let _ = cull_and_shade;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) of the kinds that [`Call::record`]
    /// returns, except for a count of thread groups. The kind is
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) also
    /// in these cases:
    ///
    /// - The elements of `arguments` have another size than the arguments of
    ///   the command, or hold something other than a 32-bit integer in the
    ///   place of one of them.
    /// - `arguments` belongs to another device.
    /// - `index` is not below the length of `arguments`.
    /// - `arguments` is also bound to a parameter that the kernel uses, or
    ///   gives its address to one.
    /// - `arguments` is an entry for reading and writing of a table of the call.
    ///
    /// The kind is [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported)
    /// on a device of the type `DeviceType::Cpu`.
    ///
    /// # Platform support
    ///
    /// A device of the type `DeviceType::Cpu` has no indirect dispatches. On
    /// one of the type `DeviceType::Cuda`, the submission waits until the GPU
    /// has finished the work before the call.
    pub fn record_indirect<T: Element>(
        &self,
        batch: &mut Batch,
        arguments: &Buffer<T>,
        index: usize,
        promise: IndirectPromise,
    ) -> Result<()> {
        let kernel = self.kernel;
        let subject = self.subject();
        let batch = batch.for_command(&kernel.device, subject.operation())?;
        let (plan, arguments) = self.prepare_indirect(arguments, index, promise)?;
        batch.record(
            subject,
            plan.uses_heap,
            self.given().tables,
            |_device, encoder| {
                kernel.inner.record_pass(
                    encoder,
                    &kernel.layout,
                    &plan,
                    self.given(),
                    Counts::Read(arguments),
                )
            },
        )
    }

    /// Runs the kernel in as many thread groups as the element `index` of
    /// `arguments` says when the call runs, and returns without waiting for it.
    ///
    /// It works as [`Call::record_indirect`] does, in a submission of its own,
    /// and the caller has to keep the contract of [`IndirectPromise::new`] for
    /// it.
    ///
    /// Available only with the `rhi` feature.
    ///
    /// # Examples
    ///
    /// This example runs a kernel with arguments that an earlier call wrote.
    /// It is compiled but not run:
    ///
    /// ```no_run
    /// use slango::{Buffer, DispatchArguments, IndirectPromise, Kernel, Result};
    ///
    /// /// # Safety
    /// ///
    /// /// The contract of `IndirectPromise::new` holds for a dispatch of
    /// /// `shade` with `arguments`. Breaking this is undefined behaviour.
    /// unsafe fn shade(
    ///     shade: &Kernel,
    ///     arguments: &Buffer<DispatchArguments>,
    ///     visible: &Buffer<u32>,
    /// ) -> Result<()> {
    ///     // SAFETY: the caller guarantees the contract for this one call.
    ///     let promise = unsafe { IndirectPromise::new() };
    ///     shade
    ///         .call()
    ///         .bind("visible", visible)
    ///         .dispatch_indirect(arguments, 0, promise)
    /// }
    /// # let _ = shade;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) of the kinds that
    /// [`Call::record_indirect`] returns, apart from those for a batch.
    ///
    /// # Platform support
    ///
    /// See [`Call::record_indirect`].
    pub fn dispatch_indirect<T: Element>(
        &self,
        arguments: &Buffer<T>,
        index: usize,
        promise: IndirectPromise,
    ) -> Result<()> {
        let kernel = self.kernel;
        let (plan, arguments) = self.prepare_indirect(arguments, index, promise)?;
        let device = kernel.device.backend();
        kernel::submit_work(device, self.subject(), plan.uses_heap, |encoder| {
            kernel.inner.record_pass(
                encoder,
                &kernel.layout,
                &plan,
                self.given(),
                Counts::Read(arguments),
            )
        })
    }

    /// Checks the call and its indirect arguments, and returns what it binds
    /// and where the arguments are.
    fn prepare_indirect<'b, T: Element>(
        &self,
        arguments: &'b Buffer<T>,
        index: usize,
        promise: IndirectPromise,
    ) -> Result<(Plan, Arguments<'b>)> {
        let kernel = self.kernel;
        let subject = self.subject();
        kernel
            .device
            .backend()
            .check_indirect_dispatch(subject.operation())?;
        let plan = call::prepare(subject, kernel, self.given())?;
        let bound = call::bound(arguments, &kernel.device);
        check_entry(
            subject,
            Command::Dispatch,
            bound.identity,
            self.given().tables,
        )?;
        let uses = bound_buffers(&plan, &self.arguments);
        let arguments = locate(subject, Command::Dispatch, &bound, index, &uses, promise)?;
        Ok((plan, arguments))
    }
}

impl Draw<'_> {
    /// Adds the draw to `batch`, with the counts of vertices and instances
    /// that the element `index` of `arguments` holds when the draw runs.
    ///
    /// An earlier command can write the arguments, so the GPU decides what the
    /// draw draws. The count of [`Draw::instances`] has no effect.
    ///
    /// The elements of `arguments` are [`DrawArguments`](crate::DrawArguments)
    /// or another type of 16 bytes that holds four 32-bit integers. slango
    /// cannot check their values, so the caller has to keep the contract of
    /// [`IndirectPromise::new`] for this draw.
    ///
    /// Available only with the `rhi` feature.
    ///
    /// # Examples
    ///
    /// In this example, a kernel writes the arguments of a draw. It is
    /// compiled but not run:
    ///
    /// ```no_run
    /// use slango::{
    ///     Buffer, Device, DrawArguments, IndirectPromise, Kernel, RenderPipeline, Result, Texture,
    /// };
    ///
    /// /// # Safety
    /// ///
    /// /// `count` writes arguments that keep the contract of
    /// /// `IndirectPromise::new` for a draw of `positions`. Breaking this is
    /// /// undefined behaviour.
    /// unsafe fn draw(
    ///     device: &Device,
    ///     count: &Kernel,
    ///     pipeline: &RenderPipeline,
    ///     positions: &Buffer<[f32; 2]>,
    ///     target: &Texture,
    /// ) -> Result<()> {
    ///     let arguments = Buffer::<DrawArguments>::zeroed(device, 1)?;
    ///     // SAFETY: the caller guarantees what `count` writes, and only this
    ///     // draw gets the promise.
    ///     let promise = unsafe { IndirectPromise::new() };
    ///     let mut batch = device.batch()?;
    ///     count
    ///         .call()
    ///         .bind("arguments", &arguments)
    ///         .record(&mut batch, [1, 1, 1])?;
    ///     pipeline
    ///         .draw()
    ///         .vertex("position", positions)
    ///         .target(target)
    ///         .record_indirect(&mut batch, &arguments, 0, promise)?;
    ///     batch.submit()?;
    ///     Ok(())
    /// }
    /// # let _ = draw;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) of the kinds that [`Draw::record`]
    /// returns, except for a count of vertices or instances. The kind is
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) also
    /// in these cases:
    ///
    /// - The elements of `arguments` have another size than the arguments of
    ///   the command, or hold something other than a 32-bit integer in the
    ///   place of one of them.
    /// - `arguments` belongs to another device.
    /// - `index` is not below the length of `arguments`.
    /// - `arguments` is also bound to a parameter or a vertex attribute that
    ///   the pipeline uses.
    /// - `arguments` is an entry for reading and writing of a table of the draw.
    pub fn record_indirect<T: Element>(
        &self,
        batch: &mut Batch,
        arguments: &Buffer<T>,
        index: usize,
        promise: IndirectPromise,
    ) -> Result<()> {
        self.record_read(batch, None, arguments, index, promise)
    }

    /// Adds the draw of the vertices that `indices` select to `batch`, with
    /// the counts that the element `index` of `arguments` holds when the draw
    /// runs.
    ///
    /// The elements of `arguments` are
    /// [`DrawIndexedArguments`](crate::DrawIndexedArguments) or another type
    /// of 20 bytes that holds five 32-bit integers. The draw works as
    /// [`Draw::record_indirect`] does otherwise, and the caller has to keep the
    /// contract of [`IndirectPromise::new`] for it.
    ///
    /// Available only with the `rhi` feature.
    ///
    /// # Examples
    ///
    /// See the example of [`Draw::record_indirect`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) of the kinds that
    /// [`Draw::record_indirect`] returns, and of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument) when
    /// `indices` belongs to another device, is empty, or is also bound to a
    /// read-write parameter that the draw uses.
    pub fn record_indexed_indirect<T: Element>(
        &self,
        batch: &mut Batch,
        indices: &Buffer<u32>,
        arguments: &Buffer<T>,
        index: usize,
        promise: IndirectPromise,
    ) -> Result<()> {
        self.record_read(batch, Some(indices), arguments, index, promise)
    }

    /// Draws with the counts of vertices and instances that the element
    /// `index` of `arguments` holds when the draw runs, and returns without
    /// waiting for it.
    ///
    /// It works as [`Draw::record_indirect`] does, in a submission of its own,
    /// and the caller has to keep the contract of [`IndirectPromise::new`] for
    /// it.
    ///
    /// Available only with the `rhi` feature.
    ///
    /// # Examples
    ///
    /// See the example of [`Draw::record_indirect`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) of the kinds that
    /// [`Draw::record_indirect`] returns, apart from those for a batch.
    pub fn submit_indirect<T: Element>(
        &self,
        arguments: &Buffer<T>,
        index: usize,
        promise: IndirectPromise,
    ) -> Result<()> {
        self.submit_read(None, arguments, index, promise)
    }

    /// Draws the vertices that `indices` select with the counts that the
    /// element `index` of `arguments` holds when the draw runs, and returns
    /// without waiting for it.
    ///
    /// It works as [`Draw::record_indexed_indirect`] does, in a submission of
    /// its own, and the caller has to keep the contract of
    /// [`IndirectPromise::new`] for it.
    ///
    /// Available only with the `rhi` feature.
    ///
    /// # Examples
    ///
    /// See the example of [`Draw::record_indirect`].
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) of the kinds that
    /// [`Draw::record_indexed_indirect`] returns, apart from those for a batch.
    pub fn submit_indexed_indirect<T: Element>(
        &self,
        indices: &Buffer<u32>,
        arguments: &Buffer<T>,
        index: usize,
        promise: IndirectPromise,
    ) -> Result<()> {
        self.submit_read(Some(indices), arguments, index, promise)
    }

    fn record_read<T: Element>(
        &self,
        batch: &mut Batch,
        indices: Option<&Buffer<u32>>,
        arguments: &Buffer<T>,
        index: usize,
        promise: IndirectPromise,
    ) -> Result<()> {
        let subject = self.subject();
        let batch = batch.for_command(&self.pipeline.device, subject.operation())?;
        let (plan, arguments) = self.prepare_indirect(indices, arguments, index, promise)?;
        batch.record_draw(
            &self.pipeline.inner,
            subject,
            &self.recording(&plan, indices.map(Buffer::backend)),
            Counts::Read(arguments),
        )
    }

    fn submit_read<T: Element>(
        &self,
        indices: Option<&Buffer<u32>>,
        arguments: &Buffer<T>,
        index: usize,
        promise: IndirectPromise,
    ) -> Result<()> {
        let (plan, arguments) = self.prepare_indirect(indices, arguments, index, promise)?;
        self.pipeline.inner.submit_draw(
            self.pipeline.device.backend(),
            self.subject(),
            &self.recording(&plan, indices.map(Buffer::backend)),
            Counts::Read(arguments),
        )
    }

    /// Checks the draw and its indirect arguments, and returns what it binds
    /// and where the arguments are.
    fn prepare_indirect<'b, T: Element>(
        &self,
        indices: Option<&Buffer<u32>>,
        arguments: &'b Buffer<T>,
        index: usize,
        promise: IndirectPromise,
    ) -> Result<(DrawPlan, Arguments<'b>)> {
        let snapshot = &self.pipeline.snapshot;
        let indices: Option<BoundIndex> = indices.map(|indices| self.bound_index(indices));
        let (plan, _lengths) = draw::plan_sources(
            snapshot,
            &self.arguments,
            &call::attached(&self.tables, &self.pipeline.device),
            &self.vertices,
            &self.targets(),
            indices,
        )?;
        let command = match indices {
            None => Command::Draw,
            Some(_) => Command::DrawIndexed,
        };
        let bound = call::bound(arguments, &self.pipeline.device);
        check_entry(self.subject(), command, bound.identity, &self.tables)?;
        let mut uses = bound_buffers(&plan.plan, &self.arguments);
        uses.extend(draw::reads(snapshot, &self.vertices, indices));
        let arguments = locate(self.subject(), command, &bound, index, &uses, promise)?;
        Ok((plan, arguments))
    }
}

/// Returns each buffer that `plan` binds or gives the address of, by the path
/// of its parameter, with its identity.
fn bound_buffers<'p>(
    plan: &Plan,
    arguments: &'p [(Cow<'_, str>, CallArgument<'_>)],
) -> Vec<(Read<'p>, usize)> {
    let entries = plan.entries.iter().filter_map(|entry| match entry.source {
        Source::Argument(argument) => Some(argument),
        Source::Uniform(_) => None,
    });
    let addresses = plan.addresses.iter().map(|address| address.argument);
    entries
        .chain(addresses)
        .filter_map(|argument| {
            let (path, argument) = arguments.get(argument)?;
            let identity = match argument {
                Argument::Address(bound) => Some(bound.identity),
                other => other.identity(),
            }?;
            Some((Read::Parameter(path), identity))
        })
        .collect()
}

/// Checks the element `index` of the argument buffer `bound` for `command`,
/// where `uses` holds the buffers that the command uses otherwise, and returns
/// the place of the arguments.
fn locate<'b>(
    subject: Subject<'_>,
    command: Command,
    bound: &Bound<&'b backend::Buffer>,
    index: usize,
    uses: &[(Read<'_>, usize)],
    promise: IndirectPromise,
) -> Result<Arguments<'b>> {
    check(subject, command, bound, index, uses)?;
    let buffer = bound
        .handle
        .rhi_buffer()
        .ok_or_else(|| subject.invalid(format!("the argument buffer of {subject} is empty")))?;
    Ok(Arguments {
        buffer,
        offset: byte_count(index * bound.stride),
        promise,
    })
}

/// Fails with [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument)
/// when the argument buffer `bound` has elements without the layout of the
/// arguments of `command`, belongs to another device, has no element `index`,
/// or is one of the buffers `uses`, which the command uses in another way.
///
/// slang-rhi moves the buffer into the state of an argument buffer for the
/// command, so another use in the same command would have no barrier that
/// fits it.
fn check<B>(
    subject: Subject<'_>,
    command: Command,
    bound: &Bound<B>,
    index: usize,
    uses: &[(Read<'_>, usize)],
) -> Result<()> {
    let integers = command.integers();
    let size = integers * size_of::<u32>();
    if bound.stride != size {
        return Err(subject.invalid(format!(
            "the argument buffer of {subject} has elements of {} bytes, and the arguments of {command} take {size} bytes",
            bound.stride
        )));
    }
    let gap = (0..integers)
        .map(|integer| integer * size_of::<u32>())
        .find(|&offset| !holds_integer(&bound.element, offset));
    if let Some(offset) = gap {
        return Err(subject.invalid(format!(
            "the argument buffer of {subject} has elements of the type `{}` without a 32-bit integer at byte {offset}, and the arguments of {command} are {integers} such integers",
            marshal::rust_type_name(&bound.element)
        )));
    }
    if !bound.on_device {
        return Err(subject.invalid(format!(
            "the argument buffer of {subject} belongs to another device"
        )));
    }
    if index >= bound.len {
        return Err(subject.invalid(format!(
            "{subject} reads its arguments from the element {index} of a buffer of {} elements",
            bound.len
        )));
    }
    let Some((other, _)) = uses
        .iter()
        .find(|(_, identity)| *identity == bound.identity)
    else {
        return Ok(());
    };
    let other = match other {
        Read::Parameter(path) => format!("the argument of the parameter `{path}`"),
        Read::Vertex(path) => format!("the vertex buffer of the attribute `{path}`"),
        Read::Index => "the index buffer".to_owned(),
    };
    Err(subject.invalid(format!(
        "one buffer holds the arguments of {command} and is {other} of {subject}, so use separate buffers"
    )))
}

/// Fails with [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument)
/// when the argument buffer `identity` of `command` is an entry of one of
/// `tables` that shaders write.
///
/// slang-rhi keeps such an entry in the state of a buffer that shaders write.
/// The state of an entry that they only read includes that of an argument
/// buffer.
fn check_entry(
    subject: Subject<'_>,
    command: Command,
    identity: usize,
    tables: &[&ResourceTable],
) -> Result<()> {
    let contents = tables.iter().map(|table| table.contents());
    if call::entry_access(contents, identity) == Some(Access::ReadWrite) {
        return Err(subject.invalid(format!(
            "one buffer holds the arguments of {command} of {subject} and is an entry that shaders write of a resource table of the {}, so use separate buffers or add it to the table with `add_buffer`",
            subject.request()
        )));
    }
    Ok(())
}

/// Returns whether an element of the type `element` holds a signed or unsigned
/// 32-bit integer at the byte `offset`, which lies in the element.
fn holds_integer(element: &BufferElementType, offset: usize) -> bool {
    match element {
        BufferElementType::Plain(ty) => is_integer(ty.scalar),
        BufferElementType::Handle(_) => false,
        BufferElementType::Arguments { scalars, .. } => scalars
            .get(offset / size_of::<u32>())
            .is_some_and(|scalar| is_integer(*scalar)),
        BufferElementType::Structure { fields, .. } => fields.iter().any(|field| {
            let StructFieldType::Plain(name) = field.ty else {
                return false;
            };
            let within = offset
                .checked_sub(field.offset)
                .filter(|within| within % 4 == 0);
            within
                .zip(integer_components(name))
                .is_some_and(|(within, components)| within / 4 < components)
        }),
    }
}

fn is_integer(scalar: Scalar) -> bool {
    matches!(scalar, Scalar::Int32 | Scalar::Uint32)
}

/// Returns the number of the components of the Slang type `name` when it is
/// `int`, `uint`, a vector of them, or an array of these, such as 6 for
/// `uint3[2]`, or `None` for every other type.
///
/// The components follow each other without a gap in every element that is as
/// small as the arguments of a command, because an array of vectors of three
/// has gaps only from its second vector on, which ends past them.
fn integer_components(name: &str) -> Option<usize> {
    let rest = name.strip_prefix('u').unwrap_or(name).strip_prefix("int")?;
    let (vector, lengths) = rest.split_once('[').unwrap_or((rest, ""));
    let components: usize = match vector {
        "" => 1,
        "1" | "2" | "3" | "4" => vector.parse().ok()?,
        _ => return None,
    };
    if lengths.is_empty() {
        return Some(components);
    }
    lengths
        .strip_suffix(']')?
        .split("][")
        .try_fold(components, |product, length| {
            product.checked_mul(length.parse().ok()?)
        })
}

#[cfg(test)]
mod tests;
