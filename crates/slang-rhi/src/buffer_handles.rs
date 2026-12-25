use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use crate::error::{Error, Operation, Result};
use crate::resource_table::{Attachments, DescriptorHandle, HandleType};

/// The number of bytes of a handle.
pub(crate) const HANDLE_SIZE: u64 = 8;

/// The handles that every element of a buffer holds at one place.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Place {
    /// The byte offset in the element.
    offset: u64,
    /// The handles without duplicates, in the order of [`order`].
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

fn order(handle: &DescriptorHandle) -> (u64, usize) {
    handle.entry()
}

impl Contents {
    /// Returns the handles of the elements of `stride` bytes in `data`, which
    /// a buffer of the device at the address `device` takes `offset` bytes
    /// into it, where each of `handles` comes with its byte offset in `data`.
    pub(crate) fn new(
        device: usize,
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
        let count = len / stride;
        let expected = (0..count).flat_map(|element| {
            let offsets: Vec<u64> = places.iter().map(|place| place.offset).collect();
            offsets
                .into_iter()
                .map(move |offset| element.saturating_mul(stride).saturating_add(offset))
        });
        if !expected.eq(sorted.iter().map(|(at, _)| *at)) {
            return invalid(
                "the elements of the data do not all hold handles at the same offsets".to_owned(),
            );
        }
        for (index, (_, handle)) in sorted.iter().enumerate() {
            let place = index.checked_rem(places.len()).unwrap_or(0);
            if let Some(place) = places.get_mut(place) {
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
        self.handles.sort_by_key(order);
        self.handles.dedup();
    }
}

/// What the crate knows about the handles in a buffer, which the clones of the
/// buffer share.
#[derive(Clone, Debug, Default)]
pub(crate) struct HandleRecord(Rc<RefCell<Known>>);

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

    fn key(&self) -> *const RefCell<Known> {
        Rc::as_ptr(&self.0)
    }

    fn submitted(&self) -> Option<Rc<Contents>> {
        self.0.borrow().submitted.clone()
    }

    /// Returns the handles that a bind can trust.
    fn trusted(&self) -> Option<Rc<Contents>> {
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
    pub(crate) name: String,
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
    fn check(
        &self,
        contents: impl Fn(&HandleRecord) -> Option<Rc<Contents>>,
        operation: Operation,
    ) -> Result<()> {
        let name = &self.name;
        let invalid = |detail: String| Err(Error::invalid(operation, detail));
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
            let Some(contents) = contents(&buffer) else {
                return invalid(format!(
                    "shaders read handles through the parameter {name} from a buffer whose handles are not known, so write its contents with Device::create_buffer_with_handles or CommandEncoder::upload_buffer_with_handles, and submit the upload before the bind"
                ));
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
                        &format!("{name}, in a buffer that it reaches,"),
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
        }
        Ok(())
    }
}

/// A write into a buffer.
#[derive(Clone, Debug)]
struct Write {
    buffer: HandleRecord,
    /// The bytes that the command writes.
    range: Range<u64>,
    /// The handles in these bytes, or `None` for bytes without known handles.
    contents: Option<Rc<Contents>>,
    /// Whether the bytes are the whole buffer.
    whole: bool,
}

#[derive(Clone, Debug)]
enum Event {
    Write(Write),
    Read(Reading),
}

/// The commands of a command encoder that write a buffer or bind one with
/// handles, in their order.
#[derive(Clone, Debug, Default)]
pub(crate) struct HandleEvents(Vec<Event>);

impl HandleEvents {
    /// Records a command that writes bytes into `buffer` without known
    /// handles, after which no bind trusts the handles of the buffer.
    pub(crate) fn overwrite(&mut self, buffer: &HandleRecord) {
        buffer.0.borrow_mut().overwritten = true;
        self.0.push(Event::Write(Write {
            buffer: buffer.clone(),
            range: 0..u64::MAX,
            contents: None,
            whole: true,
        }));
    }

    /// Records an upload of `contents` into the bytes `range` of `buffer`,
    /// which has `size` bytes.
    ///
    /// slang-rhi orders no two uploads into one buffer, so the bytes in which
    /// this one overlaps an earlier write of the encoder are not known.
    pub(crate) fn upload(
        &mut self,
        buffer: &HandleRecord,
        size: u64,
        range: Range<u64>,
        contents: Contents,
    ) {
        let unordered = self.0.iter().any(|event| match event {
            Event::Write(write) => {
                write.buffer.key() == buffer.key()
                    && write.range.start < range.end
                    && range.start < write.range.end
            }
            Event::Read(_) => false,
        });
        if unordered {
            self.overwrite(buffer);
            return;
        }
        self.0.push(Event::Write(Write {
            buffer: buffer.clone(),
            whole: range == (0..size),
            range,
            contents: Some(Rc::new(contents)),
        }));
    }

    /// Checks `reading` against what the submitted commands wrote, and records
    /// it for the check at the submission.
    pub(crate) fn read(&mut self, reading: Reading, operation: Operation) -> Result<()> {
        reading.check(HandleRecord::trusted, operation)?;
        self.0.push(Event::Read(reading));
        Ok(())
    }

    /// Forgets the handles of every buffer that a command writes, after a
    /// submission that failed.
    pub(crate) fn forget(&self) {
        for event in &self.0 {
            if let Event::Write(write) = event {
                *write.buffer.0.borrow_mut() = Known {
                    submitted: None,
                    overwritten: true,
                };
            }
        }
    }

    /// Applies the writes to the records of their buffers, after the queue has
    /// received the command buffer.
    pub(crate) fn apply(self) {
        for event in self.0 {
            let Event::Write(write) = event else { continue };
            let before = write.buffer.submitted();
            let after = write.after(before.as_ref()).unwrap_or(None);
            let mut known = write.buffer.0.borrow_mut();
            if write.whole && after.is_some() {
                known.overwritten = false;
            }
            known.submitted = after;
        }
    }
}

impl Write {
    /// Returns the handles of the buffer after the write, where `before` are
    /// those before it. A whole upload replaces them, and a partial one adds
    /// to them.
    fn after(&self, before: Option<&Rc<Contents>>) -> Result<Option<Rc<Contents>>> {
        let Some(contents) = &self.contents else {
            return Ok(None);
        };
        if self.whole {
            return Ok(Some(Rc::clone(contents)));
        }
        let Some(before) = before else {
            return Ok(None);
        };
        if !before.has_layout_of(contents) {
            return Err(Error::invalid(
                Operation::Submit,
                "an upload into a part of a buffer with handles has elements of another size, or with handles at other offsets, than the buffer",
            ));
        }
        Ok(Some(Rc::new(before.with(contents))))
    }
}

/// Checks that each bind of `recordings`, the events of the command buffers of
/// one submission in their order, reads only known handles of its attached
/// tables when the queue runs it.
///
/// The commands before a bind can write a buffer after the bind was checked
/// or without its knowledge, so the check runs again with the handles that the
/// earlier commands of the submission leave in each buffer.
pub(crate) fn check_events<'r>(
    recordings: impl IntoIterator<Item = &'r HandleEvents>,
) -> Result<()> {
    let mut written: HashMap<*const RefCell<Known>, Option<Rc<Contents>>> = HashMap::new();
    let now = |written: &HashMap<_, Option<Rc<Contents>>>, buffer: &HandleRecord| {
        written
            .get(&buffer.key())
            .cloned()
            .unwrap_or_else(|| buffer.submitted())
    };
    for event in recordings.into_iter().flat_map(|events| &events.0) {
        match event {
            Event::Write(write) => {
                let after = write.after(now(&written, &write.buffer).as_ref())?;
                written.insert(write.buffer.key(), after);
            }
            Event::Read(reading) => {
                reading.check(|buffer| now(&written, buffer), Operation::Submit)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::{Contents, Element, HandleEvents, HandleRecord, Reading, Slot, check_events};
    use crate::ErrorKind;
    use crate::error::Operation;
    use crate::resource_table::{
        Attachments, DescriptorHandle, DescriptorHandleKind, FakeTable, HandleType,
    };

    const BUFFER: HandleType = HandleType::Resource {
        kind: DescriptorHandleKind::Buffer,
        texture: None,
    };
    const SAMPLER: HandleType = HandleType::Resource {
        kind: DescriptorHandleKind::Sampler,
        texture: None,
    };
    const OPERATION: Operation = Operation::SetBuffer;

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
            name: "`records`".to_owned(),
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
            Contents::new(24, (0, &data), 16, &two_elements, OPERATION),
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
        both.apply();
        assert!(!can_read());
    }

    #[test]
    fn an_upload_over_an_earlier_one_of_the_encoder_leaves_unknown_handles() {
        let mut table = FakeTable::new(1);
        let handle = table.add(1);
        for (second, known) in [(8..16, true), (0..8, false), (0..16, false)] {
            let buffer = HandleRecord::new(plain(&[handle, handle]));
            let mut events = HandleEvents::default();
            events.upload(&buffer, 16, 0..8, plain(&[handle]));
            let count = if second == (0..16) { 2 } else { 1 };
            events.upload(&buffer, 16, second.clone(), plain(&vec![handle; count]));
            events.apply();
            assert_eq!(buffer.trusted().is_some(), known, "{second:?}");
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
