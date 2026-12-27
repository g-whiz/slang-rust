use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::rc::Rc;

use crate::device::DeviceId;
use crate::error::{Error, Operation, Result};
use crate::resource_table::{Attachments, DescriptorHandle, HandleType};
use crate::shader_object::Pass;

/// The number of bytes of a handle.
pub(crate) const HANDLE_SIZE: u64 = 8;

/// The handles that every element of a buffer holds at one place.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Place {
    /// The byte offset in the element.
    offset: u64,
    /// The handles without duplicates, in the order of
    /// [`DescriptorHandle::entry`].
    handles: Vec<DescriptorHandle>,
}

/// The handles in the contents of a buffer, whose elements all hold their
/// handles at the same places.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Contents {
    stride: u64,
    /// The places in the order of their offsets.
    places: Vec<Place>,
}

impl Contents {
    /// Returns the handles of the elements of `stride` bytes in `data`, which
    /// a buffer of the device `device` takes `offset` bytes
    /// into it, where each of `handles` comes with its byte offset in `data`.
    pub(crate) fn new(
        device: DeviceId,
        (offset, data): (u64, &[u8]),
        stride: u64,
        handles: &[(u64, DescriptorHandle)],
        operation: Operation,
    ) -> Result<Self> {
        let invalid = |detail: String| Err(Error::invalid(operation, detail));
        let len = u64::try_from(data.len()).unwrap_or(u64::MAX);
        if stride == 0 || !len.is_multiple_of(stride) || !offset.is_multiple_of(stride) {
            return invalid(format!(
                "the stride {stride} of the elements is 0 or does not divide the length {len} of the data or the offset {offset}"
            ));
        }
        let mut sorted = handles.to_vec();
        sorted.sort_by_key(|(at, _)| *at);
        let mut end = 0;
        for (at, handle) in &sorted {
            if *at < end {
                return invalid(format!(
                    "two handles overlap at the offset {at} of the data"
                ));
            }
            end = at.saturating_add(HANDLE_SIZE);
            if *at >= len
                || at % stride > stride.saturating_sub(HANDLE_SIZE)
                || stride < HANDLE_SIZE
            {
                return invalid(format!(
                    "the handle at the offset {at} of the data does not lie inside one element of {stride} bytes"
                ));
            }
            if !handle.belongs_to(device) {
                return invalid(format!(
                    "the handle at the offset {at} of the data belongs to another device"
                ));
            }
            let written = usize::try_from(*at)
                .ok()
                .and_then(|at| data.get(at..)?.first_chunk::<8>());
            if written != Some(&handle.to_bytes()) {
                return invalid(format!(
                    "the bytes at the offset {at} of the data are not those of the handle"
                ));
            }
        }
        let mut places: Vec<Place> = sorted
            .iter()
            .take_while(|(at, _)| *at < stride)
            .map(|(at, _)| Place {
                offset: *at,
                handles: Vec::new(),
            })
            .collect();
        let offsets: Vec<u64> = places.iter().map(|place| place.offset).collect();
        let expected = (0..len / stride)
            .flat_map(|element| offsets.iter().map(move |offset| element * stride + offset));
        if !expected.eq(sorted.iter().map(|(at, _)| *at)) {
            return invalid(
                "the elements of the data do not all hold handles at the same offsets".to_owned(),
            );
        }
        for element in sorted.chunks(places.len().max(1)) {
            for (place, (_, handle)) in places.iter_mut().zip(element) {
                place.handles.push(*handle);
            }
        }
        for place in &mut places {
            place.normalize();
        }
        Ok(Self { stride, places })
    }

    fn handles_at(&self, offset: u64) -> Option<&[DescriptorHandle]> {
        let place = self
            .places
            .binary_search_by_key(&offset, |place| place.offset)
            .ok()?;
        self.places.get(place).map(|place| place.handles.as_slice())
    }

    /// Returns whether the elements have the same size and hold their handles
    /// at the same places as those of `other`.
    fn has_layout_of(&self, other: &Self) -> bool {
        let offsets = |contents: &Self| -> Vec<u64> {
            contents.places.iter().map(|place| place.offset).collect()
        };
        self.stride == other.stride && offsets(self) == offsets(other)
    }

    /// Returns whether each handle of `other`, which has the same layout, is
    /// already one of the same place.
    fn includes(&self, other: &Self) -> bool {
        self.places.iter().zip(&other.places).all(|(place, added)| {
            added.handles.iter().all(|handle| {
                place
                    .handles
                    .binary_search_by_key(&handle.entry(), DescriptorHandle::entry)
                    .is_ok_and(|at| place.handles.get(at) == Some(handle))
            })
        })
    }

    /// Returns the contents with the handles of `other`, which has the same
    /// layout.
    fn with(&self, other: &Self) -> Self {
        let mut union = self.clone();
        for (place, added) in union.places.iter_mut().zip(&other.places) {
            place.handles.extend_from_slice(&added.handles);
            place.normalize();
        }
        union
    }
}

impl Place {
    fn normalize(&mut self) {
        self.handles.sort_by_key(DescriptorHandle::entry);
        self.handles.dedup();
    }
}

/// What the crate knows about the handles in a buffer, which the clones of the
/// buffer share.
///
/// Every change of it is a plain assignment, which no panic interrupts, so the
/// type is safe to use after an unwind.
#[derive(Clone, Debug, Default)]
pub(crate) struct HandleRecord(Rc<RefCell<Known>>);

impl UnwindSafe for HandleRecord {}

impl RefUnwindSafe for HandleRecord {}

/// The address of a [`HandleRecord`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RecordKey(usize);

#[derive(Debug, Default)]
struct Known {
    /// The handles after the last submission, or `None` when the crate knows
    /// none.
    submitted: Option<Rc<Contents>>,
    /// Whether a command that writes other bytes was recorded, so that a bind
    /// trusts no handle before a whole upload of handles is submitted.
    overwritten: bool,
}

impl HandleRecord {
    /// Returns the record of a new buffer with `contents`.
    pub(crate) fn new(contents: Contents) -> Self {
        Self(Rc::new(RefCell::new(Known {
            submitted: Some(Rc::new(contents)),
            overwritten: false,
        })))
    }

    /// Returns what tells the record from every other one while it lives.
    pub(crate) fn key(&self) -> RecordKey {
        RecordKey(Rc::as_ptr(&self.0).addr())
    }

    fn submitted(&self) -> Option<Rc<Contents>> {
        self.0.borrow().submitted.clone()
    }

    /// Returns whether a recorded command writes the buffer without known
    /// handles.
    #[cfg(all(test, feature = "cpu"))]
    pub(crate) fn is_overwritten(&self) -> bool {
        self.0.borrow().overwritten
    }

    /// Returns why the handles are not known to a bind, for an error message.
    fn doubt(&self) -> &'static str {
        let known = self.0.borrow();
        if known.overwritten {
            "a recorded command writes it, such as a pass whose shaders can write it or an upload without handles, whether it was submitted or not"
        } else if known.submitted.is_none() {
            "no upload of handles that covers the whole buffer was submitted"
        } else {
            "a shader can write it in the same pass, or an earlier command of the submission writes it"
        }
    }

    /// Returns the handles that a bind can trust.
    pub(crate) fn trusted(&self) -> Option<Rc<Contents>> {
        let known = self.0.borrow();
        known.submitted.clone().filter(|_| !known.overwritten)
    }
}

/// A place of a handle in the element of a structured buffer that a shader
/// declares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Slot {
    /// The byte offset in the element.
    pub(crate) offset: u64,
    pub(crate) ty: HandleType,
    /// The index of the element of the buffer that the handle names, when it
    /// is a structured buffer whose element holds handles as well.
    pub(crate) element: Option<usize>,
}

/// The element of a structured buffer that a shader declares, with handles in
/// it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Element {
    pub(crate) stride: u64,
    pub(crate) slots: Vec<Slot>,
}

/// A buffer from which the shaders of a pass read handles.
#[derive(Clone, Debug)]
pub(crate) struct Reading {
    /// The name of the parameter through which they reach the buffer.
    pub(crate) name: Rc<str>,
    pub(crate) buffer: HandleRecord,
    /// The elements that the program declares.
    pub(crate) elements: Rc<[Element]>,
    /// The index of the element of the buffer.
    pub(crate) element: usize,
    /// The tables that the command encoder holds in the pass.
    pub(crate) attachments: Attachments,
}

impl Reading {
    /// Checks that every handle that the shaders read from the buffer, and
    /// from each buffer that such a handle names, is one of the attached
    /// tables for a resource of the declared type, where `contents` returns
    /// the handles of a buffer.
    ///
    /// No such buffer is a read-write entry of the tables, because any draw or
    /// dispatch of the pass can write it before another one reads it.
    fn walk(
        &self,
        contents: impl Fn(&HandleRecord) -> Option<Rc<Contents>>,
        operation: Operation,
    ) -> Result<Walk> {
        let name = &self.name;
        let invalid = |detail: String| Err(Error::invalid(operation, detail));
        let mut reached = HashMap::new();
        let mut seen = HashSet::new();
        let mut open = vec![(self.buffer.clone(), self.element)];
        while let Some((buffer, index)) = open.pop() {
            if !seen.insert((buffer.key(), index)) {
                continue;
            }
            let Some(element) = self.elements.get(index) else {
                return invalid(format!(
                    "the element of a buffer of the parameter {name} is not known"
                ));
            };
            let contents = contents(&buffer).filter(|_| !self.attachments.can_write(buffer.key()));
            let Some(contents) = contents else {
                return Err(unknown(name, &buffer, operation));
            };
            if contents.stride != element.stride {
                return invalid(format!(
                    "the elements of a buffer with handles that shaders reach through the parameter {name} have {} bytes, and the shader declares {}",
                    contents.stride, element.stride
                ));
            }
            for slot in &element.slots {
                let Some(handles) = contents.handles_at(slot.offset) else {
                    return invalid(format!(
                        "the elements of a buffer that shaders reach through the parameter {name} hold no handle at the offset {}, where the shader declares one",
                        slot.offset
                    ));
                };
                for handle in handles {
                    self.attachments.check_handle(handle, operation)?;
                    handle.check_type(
                        slot.ty,
                        format_args!("{name}, in a buffer that it reaches,"),
                        operation,
                    )?;
                    let Some(element) = slot.element else {
                        continue;
                    };
                    let Some(next) = self.attachments.handle_record(handle) else {
                        return invalid(format!(
                            "a handle that shaders reach through the parameter {name} names no buffer"
                        ));
                    };
                    open.push((next, element));
                }
            }
            reached.insert(buffer.key(), (buffer, contents));
        }
        Ok(Walk {
            elements: Rc::clone(&self.elements),
            element: self.element,
            attachments: self.attachments.clone(),
            reached,
        })
    }
}

/// A walk of [`Reading::walk`] that found no fault, with everything that its
/// result depends on.
///
/// It keeps each of these alive, so that an equal address means the same
/// object.
#[derive(Debug)]
struct Walk {
    elements: Rc<[Element]>,
    element: usize,
    attachments: Attachments,
    /// The buffers that the shaders reach, with the handles that they held.
    reached: HashMap<RecordKey, (HandleRecord, Rc<Contents>)>,
}

impl Walk {
    /// Returns whether the walk began as that of `reading` would, a reading
    /// of the same buffer.
    fn starts_as(&self, reading: &Reading) -> bool {
        self.element == reading.element
            && self.elements == reading.elements
            && self.attachments.is_same(&reading.attachments)
    }

    /// Returns whether every buffer still holds the same handles, which
    /// `contents` returns.
    fn holds(&self, contents: impl Fn(&HandleRecord) -> Option<Rc<Contents>>) -> bool {
        self.reached
            .values()
            .all(|(buffer, before)| contents(buffer).is_some_and(|now| Rc::ptr_eq(before, &now)))
    }
}

/// The walks that found no fault, by the buffer in which they began.
#[derive(Clone, Debug, Default)]
struct Walks(HashMap<RecordKey, Vec<Rc<Walk>>>);

impl Walks {
    /// Returns the walk of `reading` with the handles that `contents` returns,
    /// or an error of `operation`. An earlier walk serves again when nothing
    /// that it depends on has changed.
    fn check(
        &mut self,
        reading: &Reading,
        contents: impl Fn(&HandleRecord) -> Option<Rc<Contents>>,
        operation: Operation,
    ) -> Result<Rc<Walk>> {
        let walks = self.0.entry(reading.buffer.key()).or_default();
        let earlier = walks
            .iter()
            .find(|walk| walk.starts_as(reading) && walk.holds(&contents));
        if let Some(walk) = earlier {
            return Ok(Rc::clone(walk));
        }
        let walk = Rc::new(reading.walk(contents, operation)?);
        walks.retain(|walk| !walk.starts_as(reading));
        walks.push(Rc::clone(&walk));
        Ok(walk)
    }

    fn extend(&mut self, other: &Self) {
        for (buffer, walks) in &other.0 {
            let known = self.0.entry(*buffer).or_default();
            known.extend(walks.iter().map(Rc::clone));
        }
    }
}

/// Returns the error of a bind whose shaders read handles through the parameter
/// `name` from `buffer`, whose handles are not known.
fn unknown(name: &str, buffer: &HandleRecord, operation: Operation) -> Error {
    Error::invalid(
        operation,
        format!(
            "shaders read handles through the parameter {name} from a buffer whose handles are not known, because {}, so write its contents with Device::create_buffer_with_handles or with one CommandEncoder::upload_buffer_with_handles that covers the whole buffer, and submit the upload before the bind",
            buffer.doubt()
        ),
    )
}

/// How a shader writes a buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WritePath {
    /// Through a binding. slang-rhi records a barrier between two dispatches of a
    /// pass that use it in different ways.
    Binding,
    /// Through an address or a handle, for which slang-rhi records no barrier
    /// inside a pass.
    Address,
}

/// An upload of handles into a buffer.
#[derive(Clone, Debug)]
struct Upload {
    buffer: HandleRecord,
    /// The handles in the bytes that the command writes.
    contents: Rc<Contents>,
    /// Whether the bytes are the whole buffer.
    whole: bool,
}

/// A bind of a pipeline in a pass.
#[derive(Clone, Debug)]
struct Bind {
    readings: Vec<Reading>,
    /// The buffers that the shaders can write through a parameter.
    writes: Vec<HandleRecord>,
    /// Those of `writes` that no barrier separates from the earlier draws and
    /// dispatches of the pass.
    unordered: HashSet<RecordKey>,
}

#[derive(Clone, Debug)]
enum Event {
    Upload(Upload),
    /// A command that writes bytes without known handles.
    Overwrite(HandleRecord),
    /// A bind whose shaders can write every read-write entry of the tables.
    Tables(Attachments),
    Bind(Bind),
    /// The start of a pass.
    Pass,
}

impl Event {
    /// Calls `each` with every buffer that the event writes, and with the upload
    /// if it is one.
    fn for_each_write(&self, mut each: impl FnMut(&HandleRecord, Option<&Upload>)) {
        match self {
            Self::Upload(upload) => each(&upload.buffer, Some(upload)),
            Self::Overwrite(buffer) => each(buffer, None),
            Self::Tables(attachments) => attachments
                .written_buffers()
                .for_each(|buffer| each(buffer, None)),
            Self::Bind(bind) => bind.writes.iter().for_each(|buffer| each(buffer, None)),
            Self::Pass => {}
        }
    }
}

/// What the binds of an open pass read.
#[derive(Clone, Debug, Default)]
struct Reached {
    /// The buffers from which they read handles, each with the name of a
    /// parameter that leads to it.
    buffers: HashMap<RecordKey, Rc<str>>,
    /// The walks that gave `buffers`, by their addresses.
    walks: HashMap<usize, Rc<Walk>>,
}

impl Reached {
    /// Checks each reading of `bind` with `walks`, where `contents` returns the
    /// handles of a buffer, and that no draw or dispatch can read handles that another one
    /// wrote without a barrier between them. Then adds the readings, or
    /// returns an error of `operation` and adds nothing.
    fn admit(
        &mut self,
        bind: &Bind,
        walks: &mut Walks,
        contents: impl Fn(&HandleRecord) -> Option<Rc<Contents>>,
        operation: Operation,
    ) -> Result<()> {
        let written: HashSet<RecordKey> = bind.writes.iter().map(HandleRecord::key).collect();
        let mut added = Vec::new();
        for reading in &bind.readings {
            let walk = walks.check(
                reading,
                |buffer| contents(buffer).filter(|_| !written.contains(&buffer.key())),
                operation,
            )?;
            added.push((walk, &reading.name));
        }
        for buffer in &bind.writes {
            if bind.unordered.contains(&buffer.key())
                && let Some(name) = self.buffers.get(&buffer.key())
            {
                return Err(Error::invalid(
                    operation,
                    format!(
                        "the shaders of the bind can write a buffer from which shaders of an earlier bind of the pass read handles through the parameter {name}, and nothing orders the write after those reads, so write the buffer in another pass, and upload its handles again before a later bind reads them"
                    ),
                ));
            }
        }
        for (walk, name) in added {
            let address = Rc::as_ptr(&walk).addr();
            if self.walks.insert(address, Rc::clone(&walk)).is_none() {
                let buffers = walk.reached.keys();
                self.buffers
                    .extend(buffers.map(|buffer| (*buffer, Rc::clone(name))));
            }
        }
        Ok(())
    }
}

/// The commands of a command encoder that write a buffer or bind one with
/// handles, in their order.
#[derive(Clone, Debug, Default)]
pub(crate) struct HandleEvents {
    events: Vec<Event>,
    /// What the binds of the open pass reach.
    reached: Reached,
    walks: Walks,
    /// The tables of the last [`Event::Tables`], unless an upload follows it.
    written: Option<Attachments>,
}

impl HandleEvents {
    /// Records a command that writes bytes into `buffer` without known
    /// handles, after which no bind trusts the handles of the buffer.
    pub(crate) fn overwrite(&mut self, buffer: &HandleRecord) {
        self.write(Event::Overwrite(buffer.clone()));
    }

    /// Records `event`, whose writes leave no known handles.
    fn write(&mut self, event: Event) {
        event.for_each_write(|buffer, _| buffer.0.borrow_mut().overwritten = true);
        self.events.push(event);
    }

    /// Records an upload of `contents` into the bytes `range` of `buffer`,
    /// which has `size` bytes.
    pub(crate) fn upload(
        &mut self,
        buffer: &HandleRecord,
        size: u64,
        range: Range<u64>,
        contents: Contents,
    ) {
        self.written = None;
        self.events.push(Event::Upload(Upload {
            buffer: buffer.clone(),
            whole: range == (0..size),
            contents: Rc::new(contents),
        }));
    }

    /// Records the start of a pass.
    pub(crate) fn begin_pass(&mut self) {
        self.reached = Reached::default();
        self.events.push(Event::Pass);
    }

    /// Checks that a bind can read handles as `reading` says, or returns an error
    /// of `operation`.
    pub(crate) fn check(&mut self, reading: &Reading, operation: Operation) -> Result<()> {
        self.walks
            .check(reading, HandleRecord::trusted, operation)
            .map(|_walk| ())
    }

    /// Records a bind of `pass` whose shaders read handles as `readings` say and
    /// can write the buffers of `writes`, after a check of each reading, or
    /// returns an error of `operation` and records nothing.
    ///
    /// Any draw or dispatch after the first one of the bind can read what an
    /// earlier one wrote, so no reading reaches a buffer of `writes`. This also
    /// holds for the readings of the earlier binds of the pass where no barrier
    /// separates them from the write, which is so for every write in a render pass
    /// and for a write through an address in any pass.
    pub(crate) fn bind(
        &mut self,
        readings: Vec<Reading>,
        writes: Vec<(HandleRecord, WritePath)>,
        pass: Pass<'_>,
        operation: Operation,
    ) -> Result<()> {
        let is_render = matches!(pass, Pass::Render { .. });
        let unordered = writes
            .iter()
            .filter(|(_, path)| is_render || *path == WritePath::Address)
            .map(|(buffer, _)| buffer.key())
            .collect();
        let bind = Bind {
            readings,
            writes: writes.into_iter().map(|(buffer, _)| buffer).collect(),
            unordered,
        };
        self.reached
            .admit(&bind, &mut self.walks, HandleRecord::trusted, operation)?;
        if !bind.readings.is_empty() || !bind.writes.is_empty() {
            self.write(Event::Bind(bind));
        }
        Ok(())
    }

    /// Records a bind whose shaders can write every read-write entry of
    /// `attachments`.
    pub(crate) fn write_tables(&mut self, attachments: &Attachments) {
        let recorded = self
            .written
            .as_ref()
            .is_some_and(|written| written.is_same(attachments));
        if !recorded && attachments.written_buffers().next().is_some() {
            self.write(Event::Tables(attachments.clone()));
            self.written = Some(attachments.clone());
        }
    }

    /// Forgets the handles of every buffer that a command writes, after a
    /// submission that failed.
    pub(crate) fn forget(&self) {
        for event in &self.events {
            event.for_each_write(|buffer, _| {
                *buffer.0.borrow_mut() = Known {
                    submitted: None,
                    overwritten: true,
                };
            });
        }
    }

    /// Applies the writes to the records of their buffers, after the queue has
    /// received the command buffer.
    pub(crate) fn apply(self) {
        for event in self.events {
            event.for_each_write(|buffer, upload| {
                let before = buffer.submitted();
                let after = upload.and_then(|upload| upload.after(before.as_ref()).unwrap_or(None));
                let mut known = buffer.0.borrow_mut();
                if upload.is_some_and(|upload| upload.whole) {
                    known.overwritten = false;
                }
                known.submitted = after;
            });
        }
    }
}

impl Upload {
    /// Returns the handles of the buffer after the upload, where `before` are
    /// those before it. A whole upload replaces them, and a partial one adds
    /// to them. One that adds nothing leaves the same object, so that the walks
    /// of the buffer stay valid.
    fn after(&self, before: Option<&Rc<Contents>>) -> Result<Option<Rc<Contents>>> {
        if self.whole {
            return Ok(Some(Rc::clone(&self.contents)));
        }
        let Some(before) = before else {
            return Ok(None);
        };
        if !before.has_layout_of(&self.contents) {
            return Err(Error::invalid(
                Operation::Submit,
                "an upload into a part of a buffer with handles has elements of another size, or with handles at other offsets, than the buffer",
            ));
        }
        if before.includes(&self.contents) {
            return Ok(Some(Rc::clone(before)));
        }
        Ok(Some(Rc::new(before.with(&self.contents))))
    }
}

/// Checks that each bind of `recordings`, the events of the command buffers of
/// one submission in their order, reads only known handles of its attached
/// tables when the queue runs it.
///
/// The commands before a bind can write a buffer after the bind was checked
/// or without its knowledge, so the check runs again with the handles that the
/// earlier commands of the submission leave in each buffer. It walks a buffer
/// again only when the handles that it reaches are no longer those of the bind.
pub(crate) fn check_events<'r>(
    recordings: impl IntoIterator<Item = &'r HandleEvents>,
) -> Result<()> {
    let mut written: HashMap<RecordKey, Option<Rc<Contents>>> = HashMap::new();
    let now = |written: &HashMap<_, Option<Rc<Contents>>>, buffer: &HandleRecord| {
        written
            .get(&buffer.key())
            .cloned()
            .unwrap_or_else(|| buffer.submitted())
    };
    let mut walks = Walks::default();
    for events in recordings {
        walks.extend(&events.walks);
        let mut reached = Reached::default();
        for event in &events.events {
            match event {
                Event::Upload(upload) => {
                    let after = upload.after(now(&written, &upload.buffer).as_ref())?;
                    written.insert(upload.buffer.key(), after);
                    continue;
                }
                Event::Pass => reached = Reached::default(),
                Event::Bind(bind) => {
                    let contents = |buffer: &HandleRecord| now(&written, buffer);
                    reached.admit(bind, &mut walks, contents, Operation::Submit)?;
                }
                Event::Overwrite(_) | Event::Tables(_) => {}
            }
            event.for_each_write(|buffer, _| {
                written.insert(buffer.key(), None);
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::{
        Contents, Element, HandleEvents, HandleRecord, Reading, Slot, Walk, Walks, WritePath,
        check_events,
    };
    use crate::ErrorKind;
    use crate::acceleration::{Recording, StateProbe, check_reads};
    use crate::device::DeviceId;
    use crate::error::Operation;
    use crate::fake::{FakeAccelerationStructure, Log};
    use crate::owned::Owned;
    use crate::ray_tracing::RayTracingPipelineFlags;
    use crate::resource_table::{
        Attachments, DescriptorHandle, DescriptorHandleKind, FakeTable, HandleType,
    };
    use crate::shader_object::Pass;

    const BUFFER: HandleType = HandleType::Resource {
        kind: DescriptorHandleKind::Buffer,
        texture: None,
    };
    const SAMPLER: HandleType = HandleType::Resource {
        kind: DescriptorHandleKind::Sampler,
        texture: None,
    };
    const OPERATION: Operation = Operation::SetBuffer;
    const READ_BEFORE: &str =
        "shaders of an earlier bind of the pass read handles through the parameter `records`";

    impl HandleEvents {
        /// Records a bind of a compute pass with `reading` alone.
        fn read(&mut self, reading: Reading, operation: Operation) -> crate::Result<()> {
            self.compute(vec![reading], &[], operation)
        }

        fn compute(
            &mut self,
            readings: Vec<Reading>,
            writes: &[HandleRecord],
            operation: Operation,
        ) -> crate::Result<()> {
            let recording = RefCell::default();
            let pass = Pass::Compute {
                recording: &recording,
                ray_queries: false,
            };
            let writes = writes
                .iter()
                .map(|write| (write.clone(), WritePath::Binding))
                .collect();
            self.bind(readings, writes, pass, operation)
        }
    }

    /// Returns elements of `stride` bytes with `handles` at their offsets.
    fn bytes(len: usize, handles: &[(u64, DescriptorHandle)]) -> Vec<u8> {
        let mut bytes = vec![0; len];
        for (at, handle) in handles {
            let at = usize::try_from(*at).expect("a small offset");
            bytes[at..at + 8].copy_from_slice(&handle.to_bytes());
        }
        bytes
    }

    fn contents(stride: u64, len: usize, handles: &[(u64, DescriptorHandle)]) -> Contents {
        let data = bytes(len, handles);
        Contents::new(FakeTable::DEVICE, (0, &data), stride, handles, OPERATION)
            .expect("the handles fit")
    }

    /// Elements of 8 bytes, each a handle.
    fn plain(handles: &[DescriptorHandle]) -> Contents {
        let handles: Vec<_> = (0..).step_by(8).zip(handles.iter().copied()).collect();
        contents(8, handles.len() * 8, &handles)
    }

    fn element(stride: u64, slots: &[(u64, HandleType, Option<usize>)]) -> Element {
        Element {
            stride,
            slots: slots
                .iter()
                .map(|&(offset, ty, element)| Slot {
                    offset,
                    ty,
                    element,
                })
                .collect(),
        }
    }

    fn reading(buffer: &HandleRecord, elements: &[Element], tables: &Attachments) -> Reading {
        Reading {
            name: "`records`".into(),
            buffer: buffer.clone(),
            elements: elements.into(),
            element: 0,
            attachments: tables.clone(),
        }
    }

    /// The reading of a buffer whose elements are handles of buffers.
    fn handles_in(buffer: &HandleRecord, tables: &Attachments) -> Reading {
        reading(buffer, &[element(8, &[(0, BUFFER, None)])], tables)
    }

    #[track_caller]
    fn assert_invalid(result: crate::Result<impl Sized>, operation: Operation, text: &str) {
        let error = result.err().expect("the call is refused");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{error}");
        assert_eq!(error.operation(), operation, "{error}");
        assert!(error.to_string().contains(text), "{error}");
    }

    #[test]
    fn contents_refuse_handles_that_do_not_fit_the_data() {
        let mut table = FakeTable::new(1);
        let (one, two) = (table.add(5), table.add(6));
        let of = |data: &[u8], offset, stride, handles: &[(u64, DescriptorHandle)]| {
            Contents::new(
                FakeTable::DEVICE,
                (offset, data),
                stride,
                handles,
                OPERATION,
            )
        };
        let two_elements = [(4, one), (20, two)];
        let data = bytes(32, &two_elements);
        of(&data, 16, 16, &two_elements).expect("each element has one handle at 4");
        of(&data, 0, 16, &[(20, two), (4, one)]).expect("the order does not matter");
        of(&data, 0, 32, &two_elements).expect("one element has two handles");
        for (offset, stride, handles, text) in [
            (0, 0, &two_elements[..], "the stride 0"),
            (0, 12, &two_elements, "the stride 12"),
            (8, 16, &two_elements, "the stride 16"),
            (0, 16, &two_elements[..1], "at the same offsets"),
            (0, 16, &two_elements[1..], "at the same offsets"),
            (0, 16, &[(4, one), (4, one)], "overlap at the offset 4"),
            (0, 16, &[(4, one), (8, one)], "overlap at the offset 8"),
            (0, 4, &two_elements, "inside one element of 4 bytes"),
            (0, 16, &[(12, one)], "inside one element of 16 bytes"),
            (0, 16, &[(32, one)], "inside one element"),
            (0, 16, &[(u64::MAX, one)], "inside one element"),
            (0, 16, &[(4, two)], "are not those of the handle"),
        ] {
            assert_invalid(of(&data, offset, stride, handles), OPERATION, text);
        }
        assert_invalid(
            Contents::new(DeviceId(24), (0, &data), 16, &two_elements, OPERATION),
            OPERATION,
            "belongs to another device",
        );
    }

    #[test]
    fn a_buffer_without_known_handles_is_refused() {
        let table = FakeTable::new(1);
        let mut events = HandleEvents::default();
        let buffer = HandleRecord::default();
        assert_invalid(
            events.read(handles_in(&buffer, &table.attached()), OPERATION),
            OPERATION,
            "whose handles are not known",
        );
    }

    #[test]
    fn a_buffer_is_checked_against_the_declared_element_and_the_attached_tables() {
        let mut table = FakeTable::new(1);
        let mut other = FakeTable::new(2);
        let early = table.attached();
        let handle = table.add(5);
        let foreign = other.add(5);
        let tables = table.attached();
        let buffer = HandleRecord::new(contents(16, 32, &[(4, handle), (20, handle)]));
        let read = |buffer: &HandleRecord, element: Element, tables: &Attachments| {
            HandleEvents::default().read(reading(buffer, &[element], tables), OPERATION)
        };
        read(&buffer, element(16, &[(4, BUFFER, None)]), &tables).expect("it fits");
        for (declared, attached, text) in [
            (element(8, &[(0, BUFFER, None)]), &tables, "have 16 bytes"),
            (
                element(16, &[(8, BUFFER, None)]),
                &tables,
                "no handle at the offset 8",
            ),
            (
                element(16, &[(4, SAMPLER, None)]),
                &tables,
                "takes the handle of a sampler",
            ),
            (
                element(16, &[(4, HandleType::Other, None)]),
                &tables,
                "that no resource table holds",
            ),
            (element(16, &[(4, BUFFER, None)]), &early, "is not attached"),
            (
                element(16, &[(4, BUFFER, None)]),
                &other.attached(),
                "is not attached",
            ),
        ] {
            assert_invalid(read(&buffer, declared, attached), OPERATION, text);
        }
        let mixed = HandleRecord::new(plain(&[handle, foreign]));
        let declared = element(8, &[(0, BUFFER, None)]);
        assert_invalid(
            read(&mixed, declared.clone(), &tables),
            OPERATION,
            "is not attached",
        );
        read(&mixed, declared, &FakeTable::both(&table, &other)).expect("both are attached");
    }

    #[test]
    fn the_check_follows_nested_buffers_and_ends_at_a_cycle() {
        let mut table = FakeTable::new(1);
        let leaf = table.add(5);
        let inner = HandleRecord::new(plain(&[leaf]));
        let inner_handle = table.add_with(6, &inner);
        let unknown = table.add(7);
        let outer = HandleRecord::new(plain(&[inner_handle]));
        let nested = [
            element(8, &[(0, BUFFER, Some(1))]),
            element(8, &[(0, BUFFER, None)]),
        ];
        let read = |buffer: &HandleRecord, elements: &[Element], table: &FakeTable| {
            HandleEvents::default().read(reading(buffer, elements, &table.attached()), OPERATION)
        };
        read(&outer, &nested, &table).expect("both buffers fit");
        let wrong = [nested[0].clone(), element(8, &[(0, SAMPLER, None)])];
        assert_invalid(
            read(&outer, &wrong, &table),
            OPERATION,
            "takes the handle of a sampler",
        );
        assert_invalid(
            read(&HandleRecord::new(plain(&[unknown])), &nested, &table),
            OPERATION,
            "whose handles are not known",
        );

        let ring = HandleRecord::default();
        let ring_handle = table.add_with(8, &ring);
        let mut events = HandleEvents::default();
        events.upload(&ring, 8, 0..8, plain(&[ring_handle]));
        events.apply();
        let cyclic = [element(8, &[(0, BUFFER, Some(0))])];
        read(&ring, &cyclic, &table).expect("the walk ends");
    }

    #[test]
    fn an_upload_of_a_whole_buffer_replaces_the_handles_and_a_partial_one_adds_to_them() {
        let mut table = FakeTable::new(1);
        let handles = [table.add(1), table.add(2), table.add(3)];
        let uploads = |buffer: &HandleRecord, range: std::ops::Range<u64>, contents| {
            let mut events = HandleEvents::default();
            events.upload(buffer, 16, range, contents);
            check_events([&events])?;
            events.apply();
            Ok(buffer.submitted())
        };
        let known = |contents: Contents| crate::Result::Ok(Some(Rc::new(contents)));
        let same = |one: crate::Result<Option<Rc<Contents>>>, other: crate::Result<_>| {
            assert_eq!(one.expect("it uploads"), other.expect("it is known"));
        };

        let buffer = HandleRecord::default();
        same(
            uploads(&buffer, 0..8, plain(&handles[..1])),
            crate::Result::Ok(None),
        );
        same(
            uploads(&buffer, 0..16, plain(&handles[..2])),
            known(plain(&handles[..2])),
        );
        same(
            uploads(&buffer, 8..16, plain(&handles[2..])),
            known(contents(
                8,
                24,
                &[(0, handles[0]), (8, handles[1]), (16, handles[2])],
            )),
        );
        assert_invalid(
            uploads(&buffer, 0..8, contents(8, 8, &[])),
            Operation::Submit,
            "with handles at other offsets",
        );
        let wide = contents(16, 16, &[(8, handles[2])]);
        same(uploads(&buffer, 0..16, wide.clone()), known(wide));
    }

    #[test]
    fn partial_uploads_into_a_buffer_without_known_handles_leave_the_need_for_a_whole_one() {
        let mut table = FakeTable::new(1);
        let handle = table.add(1);
        let buffer = HandleRecord::default();
        for range in [0..8, 8..16] {
            let mut events = HandleEvents::default();
            events.upload(&buffer, 16, range, plain(&[handle]));
            events.apply();
        }
        assert_invalid(
            HandleEvents::default().read(handles_in(&buffer, &table.attached()), OPERATION),
            OPERATION,
            "no upload of handles that covers the whole buffer was submitted",
        );
    }

    #[test]
    fn a_recorded_write_of_other_bytes_ends_the_trust_in_the_handles_at_once() {
        let mut table = FakeTable::new(1);
        let handle = table.add(1);
        let tables = table.attached();
        let buffer = HandleRecord::new(plain(&[handle]));
        let can_read = || {
            HandleEvents::default()
                .read(handles_in(&buffer, &tables), OPERATION)
                .is_ok()
        };
        let whole = || {
            let mut events = HandleEvents::default();
            events.upload(&buffer, 8, 0..8, plain(&[handle]));
            events
        };
        assert!(can_read());
        let mut plain_write = HandleEvents::default();
        plain_write.overwrite(&buffer);
        assert!(!can_read());
        let upload = whole();
        assert!(!can_read());
        upload.apply();
        assert!(can_read());
        plain_write.apply();
        assert!(!can_read());
        whole().apply();
        assert!(can_read());
        let failed = whole();
        failed.forget();
        assert!(!can_read());

        let mut both = HandleEvents::default();
        both.overwrite(&buffer);
        both.upload(&buffer, 8, 0..8, plain(&[handle]));
        assert!(!can_read());
        both.apply();
        assert!(can_read());
    }

    #[test]
    fn a_later_upload_of_the_encoder_counts_as_one_of_a_later_submission_does() {
        let mut table = FakeTable::new(1);
        let [old, first, last] = [1, 2, 3].map(|value| table.add(value));
        for (range, count) in [(8..16, 1), (0..8, 1), (0..16, 2)] {
            let uploads = |separate: bool| {
                let buffer = HandleRecord::new(plain(&[old, old]));
                let mut events = HandleEvents::default();
                events.upload(&buffer, 16, 0..8, plain(&[first]));
                if separate {
                    std::mem::take(&mut events).apply();
                }
                events.upload(&buffer, 16, range.clone(), plain(&vec![last; count]));
                events.apply();
                buffer.trusted()
            };
            let known = uploads(false);
            assert!(known.is_some(), "{range:?}");
            assert_eq!(known, uploads(true), "{range:?}");
        }
    }

    #[test]
    fn the_submission_checks_each_bind_after_the_writes_before_it() {
        let (mut first, mut second) = (FakeTable::new(1), FakeTable::new(2));
        let (old, new) = (first.add(1), second.add(2));
        let only_first = first.attached();
        let buffer = HandleRecord::new(plain(&[old]));
        let upload = |events: &mut HandleEvents| {
            events.upload(&buffer, 8, 0..8, plain(&[new]));
        };
        let read = |events: &mut HandleEvents| {
            events
                .read(handles_in(&buffer, &only_first), OPERATION)
                .expect("the submitted handles are attached");
        };
        let refused = |recordings: &[&HandleEvents]| {
            assert_invalid(
                check_events(recordings.iter().copied()),
                Operation::Submit,
                "is not attached",
            );
        };

        let mut one = HandleEvents::default();
        upload(&mut one);
        read(&mut one);
        refused(&[&one]);

        let mut reads_first = HandleEvents::default();
        read(&mut reads_first);
        upload(&mut reads_first);
        check_events([&reads_first]).expect("the bind reads the old handles");

        let (mut writer, mut reader) = (HandleEvents::default(), HandleEvents::default());
        upload(&mut writer);
        read(&mut reader);
        check_events([&reader, &writer]).expect("the reader runs first");
        refused(&[&writer, &reader]);
        writer.apply();
        refused(&[&reader]);
    }

    #[test]
    fn a_bind_that_can_write_a_buffer_ends_the_trust_in_its_handles() {
        let mut table = FakeTable::new(1);
        let handle = table.add(1);
        let tables = table.attached();
        let new = || HandleRecord::new(plain(&[handle]));
        let write = |events: &mut HandleEvents, buffer: &HandleRecord| {
            events
                .compute(Vec::new(), std::slice::from_ref(buffer), OPERATION)
                .expect("the bind reads no handles");
        };
        let unknown = "whose handles are not known";

        let buffer = new();
        let mut one = HandleEvents::default();
        write(&mut one, &buffer);
        assert_invalid(
            one.read(handles_in(&buffer, &tables), OPERATION),
            OPERATION,
            unknown,
        );

        let buffer = new();
        let (mut writer, mut reader) = (HandleEvents::default(), HandleEvents::default());
        reader
            .read(handles_in(&buffer, &tables), OPERATION)
            .expect("the bind comes before the write");
        write(&mut writer, &buffer);
        check_events([&reader, &writer]).expect("the reader runs first");
        assert_invalid(check_events([&writer, &reader]), Operation::Submit, unknown);
        writer.apply();
        assert_invalid(check_events([&reader]), Operation::Submit, unknown);
        assert_invalid(
            HandleEvents::default().read(handles_in(&buffer, &tables), OPERATION),
            OPERATION,
            unknown,
        );
        let mut upload = HandleEvents::default();
        upload.upload(&buffer, 8, 0..8, plain(&[handle]));
        upload.apply();
        HandleEvents::default()
            .read(handles_in(&buffer, &tables), OPERATION)
            .expect("a whole upload makes the handles known");
    }

    #[test]
    fn a_refused_bind_leaves_the_handles_that_it_could_write_known() {
        let mut table = FakeTable::new(1);
        let handle = table.add(1);
        let tables = table.attached();
        let inner = HandleRecord::new(plain(&[handle]));
        let outer = HandleRecord::new(plain(&[table.add_with(2, &inner)]));
        let nested = [
            element(8, &[(0, BUFFER, Some(1))]),
            element(8, &[(0, BUFFER, None)]),
        ];
        let mut events = HandleEvents::default();
        for written in [&outer, &inner] {
            assert_invalid(
                events.compute(
                    vec![reading(&outer, &nested, &table.attached())],
                    std::slice::from_ref(written),
                    OPERATION,
                ),
                OPERATION,
                "a shader can write it",
            );
        }
        assert!(events.events.is_empty());
        events
            .read(handles_in(&inner, &tables), OPERATION)
            .expect("the handles are still known");
    }

    #[test]
    fn a_render_pass_refuses_a_write_of_a_buffer_from_which_an_earlier_draw_reads_handles() {
        let mut table = FakeTable::new(1);
        let handle = table.add(1);
        let buffer = HandleRecord::new(plain(&[handle]));
        let (recording, textures) = (RefCell::default(), RefCell::default());
        let pass = Pass::Render {
            textures: &textures,
            recording: &recording,
        };
        let mut events = HandleEvents::default();
        let write = |events: &mut HandleEvents| {
            let writes = vec![(buffer.clone(), WritePath::Binding)];
            events.bind(Vec::new(), writes, pass, OPERATION)
        };
        events.begin_pass();
        events
            .bind(
                vec![handles_in(&buffer, &table.attached())],
                Vec::new(),
                pass,
                OPERATION,
            )
            .expect("the handles are known");
        assert_invalid(write(&mut events), OPERATION, READ_BEFORE);
        events.begin_pass();
        write(&mut events).expect("a later pass writes the buffer");
    }

    #[test]
    fn a_write_through_an_address_is_refused_after_an_earlier_bind_of_the_pass_reads_handles() {
        let mut table = FakeTable::new(1);
        let handle = table.add(1);
        let recording = RefCell::default();
        let compute = Pass::Compute {
            recording: &recording,
            ray_queries: false,
        };
        for pass in [
            compute,
            Pass::RayTracing {
                recording: &recording,
                flags: RayTracingPipelineFlags::empty(),
            },
        ] {
            let after_a_read = |path| {
                let buffer = HandleRecord::new(plain(&[handle]));
                let mut events = HandleEvents::default();
                events.begin_pass();
                let reading = handles_in(&buffer, &table.attached());
                events
                    .bind(vec![reading], Vec::new(), pass, OPERATION)
                    .expect("the handles are known");
                let writes = vec![(buffer, path)];
                let result = events.bind(Vec::new(), writes.clone(), pass, OPERATION);
                (events, writes, result)
            };
            let (mut events, writes, refused) = after_a_read(WritePath::Address);
            assert_invalid(refused, OPERATION, READ_BEFORE);
            events.begin_pass();
            events
                .bind(Vec::new(), writes, pass, OPERATION)
                .expect("a later pass writes the buffer");
            let (_, _, ordered) = after_a_read(WritePath::Binding);
            ordered.expect("a barrier separates the dispatches");
        }
    }

    #[test]
    fn the_submission_refuses_a_pass_that_writes_a_buffer_which_newer_handles_reach() {
        let mut table = FakeTable::new(1);
        let leaf = table.add(1);
        let [old, new] = [2, 3].map(|value| {
            let record = HandleRecord::new(plain(&[leaf]));
            (table.add_with(value, &record), record)
        });
        let outer = HandleRecord::new(plain(&[old.0]));
        let elements = [
            element(8, &[(0, BUFFER, Some(1))]),
            element(8, &[(0, BUFFER, None)]),
        ];
        let recording = RefCell::default();
        let pass = Pass::RayTracing {
            recording: &recording,
            flags: RayTracingPipelineFlags::empty(),
        };
        let mut events = HandleEvents::default();
        events.begin_pass();
        events
            .bind(
                vec![reading(&outer, &elements, &table.attached())],
                Vec::new(),
                pass,
                OPERATION,
            )
            .expect("the handles are known");
        events
            .bind(
                Vec::new(),
                vec![(new.1, WritePath::Address)],
                pass,
                OPERATION,
            )
            .expect("the submitted handles do not reach the buffer");
        check_events([&events]).expect("the handles are the same");
        let mut upload = HandleEvents::default();
        upload.upload(&outer, 8, 0..8, plain(&[new.0]));
        upload.apply();
        assert_invalid(check_events([&events]), Operation::Submit, READ_BEFORE);
    }

    /// Returns the walks from `buffer` that `events` holds.
    fn walks(events: &HandleEvents, buffer: &HandleRecord) -> Vec<Rc<Walk>> {
        events
            .walks
            .0
            .get(&buffer.key())
            .cloned()
            .unwrap_or_default()
    }

    /// Submits an upload of `contents` that covers `buffer`, which has 8 bytes.
    fn replace(buffer: &HandleRecord, contents: Contents) {
        let mut upload = HandleEvents::default();
        upload.upload(buffer, 8, 0..8, contents);
        upload.apply();
    }

    #[test]
    fn a_walk_serves_every_bind_that_reads_the_same_handles_in_the_same_way() {
        let mut table = FakeTable::new(1);
        let inner = HandleRecord::new(plain(&[table.add(1)]));
        let outer = HandleRecord::new(plain(&[table.add_with(2, &inner)]));
        let elements = [
            element(8, &[(0, BUFFER, Some(1))]),
            element(8, &[(0, BUFFER, None)]),
        ];
        let mut events = HandleEvents::default();
        let read = |events: &mut HandleEvents| {
            let reading = reading(&outer, &elements, &table.attached());
            events.check(&reading, OPERATION).expect("they are known");
            events.read(reading, OPERATION).expect("they are known");
        };
        events.begin_pass();
        read(&mut events);
        let first = walks(&events, &outer);
        events.begin_pass();
        read(&mut events);
        let second = walks(&events, &outer);
        assert_eq!((first.len(), second.len()), (1, 1));
        assert!(Rc::ptr_eq(&first[0], &second[0]));
        assert_eq!(first[0].reached.len(), 2);

        let mut submission = Walks::default();
        submission.extend(&events.walks);
        let again = submission
            .check(
                &reading(&outer, &elements, &table.attached()),
                HandleRecord::submitted,
                Operation::Submit,
            )
            .expect("they are known");
        assert!(Rc::ptr_eq(&first[0], &again));
    }

    #[test]
    fn a_partial_upload_of_handles_that_the_buffer_has_keeps_its_walks() {
        let mut table = FakeTable::new(1);
        let handles = [table.add(1), table.add(2), table.add(3)];
        let buffer = HandleRecord::new(plain(&handles[..2]));
        let mut events = HandleEvents::default();
        events
            .read(handles_in(&buffer, &table.attached()), OPERATION)
            .expect("the handles are attached");
        for (handle, is_known) in [(1, true), (0, true), (2, false)] {
            let mut upload = HandleEvents::default();
            upload.upload(&buffer, 16, 0..8, plain(&handles[handle..=handle]));
            upload.apply();
            let walks = walks(&events, &buffer);
            assert_eq!(walks[0].holds(HandleRecord::trusted), is_known);
        }
    }

    #[test]
    fn a_walk_does_not_hide_handles_that_another_submission_replaced() {
        let (mut table, mut other) = (FakeTable::new(1), FakeTable::new(2));
        let (old, new, foreign) = (table.add(1), table.add(2), other.add(3));
        let tables = table.attached();
        let buffer = HandleRecord::new(plain(&[old]));
        let mut events = HandleEvents::default();
        let read = |events: &mut HandleEvents| events.read(handles_in(&buffer, &tables), OPERATION);
        events.begin_pass();
        read(&mut events).expect("the handles are attached");
        let before = walks(&events, &buffer);
        replace(&buffer, plain(&[new]));
        read(&mut events).expect("the new handles are attached");
        let after = walks(&events, &buffer);
        assert_eq!(after.len(), 1);
        assert!(!Rc::ptr_eq(&before[0], &after[0]));
        check_events([&events]).expect("both binds read the new handles");
        replace(&buffer, plain(&[foreign]));
        assert_invalid(read(&mut events), OPERATION, "is not attached");
        assert_invalid(
            check_events([&events]),
            Operation::Submit,
            "is not attached",
        );
    }

    #[test]
    fn a_walk_does_not_hide_an_entry_that_needs_a_flag_from_a_later_pipeline() {
        let log = Log::new();
        let probe = StateProbe::default();
        probe
            .build_with(RayTracingPipelineFlags::SPHERES, &[])
            .apply();
        let raw = FakeAccelerationStructure::create(&log, "scene");
        // SAFETY: the new fake structure carries one reference, which `adopt`
        // takes.
        let scene = probe.retained(unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null"));
        let mut table = FakeTable::new(1);
        let handle = table.add_structure(5, &scene);
        let tables = table.attached();
        let buffer = HandleRecord::new(plain(&[handle]));
        let structure = HandleType::Resource {
            kind: DescriptorHandleKind::AccelerationStructure,
            texture: None,
        };
        let trace = |pipelines: &[RayTracingPipelineFlags]| {
            let mut recording = Recording::default();
            recording.retain_entries(tables.structures());
            let mut kept: Vec<Rc<Walk>> = Vec::new();
            for &flags in pipelines {
                let reading = reading(&buffer, &[element(8, &[(0, structure, None)])], &tables);
                let pass = Pass::RayTracing {
                    recording: &RefCell::default(),
                    flags,
                };
                recording
                    .handles_mut()
                    .bind(vec![reading], Vec::new(), pass, OPERATION)
                    .expect("the table is attached");
                recording.mark_entries_traced(flags);
                kept.extend(walks(recording.handles_mut(), &buffer));
            }
            assert!(kept.iter().all(|walk| Rc::ptr_eq(walk, &kept[0])));
            check_reads(&[recording])
        };
        let (none, spheres) = (
            RayTracingPipelineFlags::empty(),
            RayTracingPipelineFlags::SPHERES,
        );
        trace(&[spheres, spheres]).expect("both pipelines have the flag");
        for pipelines in [[spheres, none], [none, spheres]] {
            assert_invalid(trace(&pipelines), Operation::Submit, "flags SPHERES, which");
        }
    }

    #[test]
    fn a_walk_does_not_hide_a_write_of_a_shader_in_the_same_pass() {
        let mut table = FakeTable::new(1);
        let handle = table.add(1);
        let tables = table.attached();
        for in_the_same_bind in [true, false] {
            let buffer = HandleRecord::new(plain(&[handle]));
            let mut events = HandleEvents::default();
            events.begin_pass();
            events
                .read(handles_in(&buffer, &tables), OPERATION)
                .expect("the handles are known");
            let written = std::slice::from_ref(&buffer);
            let reading = || vec![handles_in(&buffer, &tables)];
            let refused = if in_the_same_bind {
                events.compute(reading(), written, OPERATION)
            } else {
                events
                    .compute(Vec::new(), written, OPERATION)
                    .expect("a barrier separates the dispatches");
                events.compute(reading(), &[], OPERATION)
            };
            assert_invalid(refused, OPERATION, "whose handles are not known");
        }
    }

    #[test]
    fn a_walk_serves_no_bind_with_other_tables_or_another_element() {
        let (mut table, mut other) = (FakeTable::new(1), FakeTable::new(2));
        let handle = table.add(1);
        other.add(2);
        let tables = table.attached();
        let buffer = HandleRecord::new(plain(&[handle]));
        let mut events = HandleEvents::default();
        events.begin_pass();
        events
            .read(handles_in(&buffer, &tables), OPERATION)
            .expect("the handle is attached");
        assert_invalid(
            events.read(handles_in(&buffer, &other.attached()), OPERATION),
            OPERATION,
            "is not attached",
        );
        let samplers = [element(8, &[(0, SAMPLER, None)])];
        assert_invalid(
            events.read(reading(&buffer, &samplers, &tables), OPERATION),
            OPERATION,
            "takes the handle of a sampler",
        );
        let mut second = reading(
            &buffer,
            &[element(8, &[(0, BUFFER, None)]), samplers[0].clone()],
            &tables,
        );
        events
            .read(second.clone(), OPERATION)
            .expect("the first element fits");
        second.element = 1;
        assert_invalid(
            events.read(second, OPERATION),
            OPERATION,
            "takes the handle of a sampler",
        );
        table.add_written(3, &buffer);
        assert_invalid(
            events.read(handles_in(&buffer, &table.attached()), OPERATION),
            OPERATION,
            "a shader can write it",
        );
    }

    #[test]
    fn a_walk_does_not_hide_a_change_of_a_nested_buffer() {
        let (mut table, mut other) = (FakeTable::new(1), FakeTable::new(2));
        let (leaf, foreign) = (table.add(1), other.add(2));
        let inner = HandleRecord::new(plain(&[leaf]));
        let outer = HandleRecord::new(plain(&[table.add_with(3, &inner)]));
        let elements = [
            element(8, &[(0, BUFFER, Some(1))]),
            element(8, &[(0, BUFFER, None)]),
        ];
        let tables = table.attached();
        let read =
            |events: &mut HandleEvents| events.read(reading(&outer, &elements, &tables), OPERATION);
        let mut events = HandleEvents::default();
        events.begin_pass();
        read(&mut events).expect("both buffers are known");
        assert_invalid(
            events.compute(
                vec![reading(&outer, &elements, &tables)],
                std::slice::from_ref(&inner),
                OPERATION,
            ),
            OPERATION,
            "whose handles are not known",
        );
        replace(&inner, plain(&[foreign]));
        assert_invalid(read(&mut events), OPERATION, "is not attached");
        assert_invalid(
            check_events([&events]),
            Operation::Submit,
            "is not attached",
        );
    }

    #[test]
    fn the_writes_of_the_same_tables_are_recorded_once_between_two_uploads() {
        let mut table = FakeTable::new(1);
        let handle = table.add(1);
        let buffer = HandleRecord::new(plain(&[handle]));
        let read_only = table.attached();
        table.add_written(2, &buffer);
        let tables = table.attached();
        let mut events = HandleEvents::default();
        events.write_tables(&read_only);
        assert_eq!(events.events.len(), 0);
        for _ in 0..3 {
            events.begin_pass();
            events.write_tables(&tables);
        }
        assert_eq!(events.events.len(), 4);
        events.upload(&buffer, 8, 0..8, plain(&[handle]));
        events.write_tables(&tables);
        assert_eq!(events.events.len(), 6);
        assert_invalid(
            HandleEvents::default().read(handles_in(&buffer, &read_only), OPERATION),
            OPERATION,
            "a recorded command writes it",
        );
        events.apply();
        assert_eq!(buffer.submitted(), None);
    }

    #[test]
    fn no_shader_reads_handles_from_a_read_write_entry_of_its_tables() {
        let mut table = FakeTable::new(1);
        let handle = table.add(1);
        let buffer = HandleRecord::new(plain(&[handle]));
        table.add_written(2, &buffer);
        assert_invalid(
            HandleEvents::default().read(handles_in(&buffer, &table.attached()), OPERATION),
            OPERATION,
            "a shader can write it in the same pass",
        );
    }

    #[test]
    fn a_bind_before_a_write_of_other_bytes_is_submitted_and_one_after_it_is_not() {
        let mut table = FakeTable::new(1);
        let handle = table.add(1);
        let buffer = HandleRecord::new(plain(&[handle]));
        let (mut writer, mut reader) = (HandleEvents::default(), HandleEvents::default());
        reader
            .read(handles_in(&buffer, &table.attached()), OPERATION)
            .expect("the handles are known");
        writer.overwrite(&buffer);
        check_events([&reader, &writer]).expect("the reader runs first");
        assert_invalid(
            check_events([&writer, &reader]),
            Operation::Submit,
            "whose handles are not known",
        );
    }

    #[test]
    fn the_submission_checks_a_nested_buffer_that_an_earlier_command_wrote() {
        let mut table = FakeTable::new(1);
        let leaf = table.add(1);
        let inner = HandleRecord::new(plain(&[leaf]));
        let outer = HandleRecord::new(plain(&[table.add_with(2, &inner)]));
        let elements = [
            element(8, &[(0, BUFFER, Some(1))]),
            element(8, &[(0, BUFFER, None)]),
        ];
        let mut reader = HandleEvents::default();
        reader
            .read(reading(&outer, &elements, &table.attached()), OPERATION)
            .expect("the handles are known");
        let mut writer = HandleEvents::default();
        writer.overwrite(&inner);
        check_events([&reader]).expect("nothing is written before it");
        assert_invalid(
            check_events([&writer, &reader]),
            Operation::Submit,
            "whose handles are not known",
        );
    }
}
