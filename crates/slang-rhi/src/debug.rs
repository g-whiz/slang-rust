use std::ffi::CString;
use std::mem;
use std::ptr::NonNull;

use slang_rhi_sys::{ICommandEncoder, MarkerColor};

use crate::command::CommandEncoder;
use crate::error::{Error, Operation, Result};
use crate::guard;

impl CommandEncoder {
    /// Begins a group of the commands that follow, with the name `name` and
    /// the colour `colour`, which a graphics debugger shows.
    ///
    /// The group lasts until the matching
    /// [`CommandEncoder::pop_debug_group`]. It holds uploads, passes, and
    /// other groups. [`CommandEncoder::finish`] ends every group that is still
    /// open. `colour` gives red, green, and blue, each from 0 to 1.
    ///
    /// # Examples
    ///
    /// This example records a compute pass in a group and marks its end:
    ///
    /// ```
    /// use slang_rhi::{CommandEncoder, ComputePipeline};
    ///
    /// fn blur(encoder: &mut CommandEncoder, pipeline: &ComputePipeline) -> slang_rhi::Result<()> {
    ///     encoder.push_debug_group("blur", [0.0, 0.5, 1.0])?;
    ///     encoder.compute_pass(|pass| {
    ///         pass.bind_pipeline(pipeline, |_root| slang_rhi::Result::Ok(()))?;
    ///         pass.dispatch([8, 8, 1])
    ///     })?;
    ///     encoder.insert_debug_marker("blurred", [1.0, 1.0, 1.0])?;
    ///     encoder.pop_debug_group()
    /// }
    /// # let _ = blur;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when `name` holds a NUL byte or a value
    /// of `colour` is not from 0 to 1. No group begins then.
    ///
    /// # Platform support
    ///
    /// On Vulkan, the group reaches the debugger only on a device with
    /// [`DeviceDesc::with_debug_labels`](crate::DeviceDesc::with_debug_labels).
    /// On Direct3D 12, it does so only when slang-rhi finds the library
    /// `WinPixEventRuntime.dll`. On a CUDA or CPU device, it has no effect.
    pub fn push_debug_group(&mut self, name: &str, colour: [f32; 3]) -> Result<()> {
        let label = Label::new(name, colour, Operation::PushDebugGroup)?;
        let (encoder, groups) = self.debug_groups_mut();
        // SAFETY: the encoder is live while `self` lives, it is not finished,
        // because `finish` consumes `self`, no pass of it is open, because
        // every pass ends before its method returns or unwinds, and `groups`
        // counts its groups.
        unsafe { groups.push(encoder, &label) };
        Ok(())
    }

    /// Ends the group that the last [`CommandEncoder::push_debug_group`]
    /// without a matching call of this method began.
    ///
    /// # Examples
    ///
    /// See the example of [`CommandEncoder::push_debug_group`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when no group of the encoder is open.
    ///
    /// # Platform support
    ///
    /// On Vulkan, the call only checks and counts on a device without
    /// [`DeviceDesc::with_debug_labels`](crate::DeviceDesc::with_debug_labels).
    pub fn pop_debug_group(&mut self) -> Result<()> {
        let (encoder, groups) = self.debug_groups_mut();
        // SAFETY: as in `push_debug_group`.
        unsafe { groups.pop(encoder) }
    }

    /// Records a marker with the name `name` and the colour `colour` between
    /// two commands, which a graphics debugger shows.
    ///
    /// `colour` gives red, green, and blue, each from 0 to 1.
    ///
    /// # Examples
    ///
    /// See the example of [`CommandEncoder::push_debug_group`].
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, when `name` holds a NUL byte or a value
    /// of `colour` is not from 0 to 1.
    ///
    /// # Platform support
    ///
    /// The marker reaches the debugger where a group of
    /// [`CommandEncoder::push_debug_group`] does, which on Vulkan needs
    /// [`DeviceDesc::with_debug_labels`](crate::DeviceDesc::with_debug_labels).
    pub fn insert_debug_marker(&mut self, name: &str, colour: [f32; 3]) -> Result<()> {
        let label = Label::new(name, colour, Operation::InsertDebugMarker)?;
        let (encoder, groups) = self.debug_groups_mut();
        // SAFETY: as in `push_debug_group`.
        unsafe { groups.insert_marker(encoder, &label) };
        Ok(())
    }
}

/// The name and the colour of a group or a marker, in the types of slang-rhi.
#[derive(Debug)]
struct Label {
    name: CString,
    colour: MarkerColor,
}

impl Label {
    /// Checks and converts a name and a colour for `operation`.
    ///
    /// The Direct3D 12 backend of slang-rhi converts each value of the colour
    /// of a group or a marker, scaled to 255, to an integer of 8 bits, which is
    /// undefined behaviour in C++ for a value that does not fit.
    fn new(name: &str, colour: [f32; 3], operation: Operation) -> Result<Self> {
        let name = CString::new(name).map_err(|error| {
            Error::invalid(
                operation,
                format!(
                    "the name holds a NUL byte at the position {}",
                    error.nul_position()
                ),
            )
        })?;
        if !colour.iter().all(|value| (0.0..=1.0).contains(value)) {
            return Err(Error::invalid(
                operation,
                format!("the colour {colour:?} has a value that is not from 0 to 1"),
            ));
        }
        let [r, g, b] = colour;
        Ok(Self {
            name,
            colour: MarkerColor { r, g, b },
        })
    }
}

/// The count of the debug groups that are open on one command encoder, and
/// whether its groups and markers reach slang-rhi.
///
/// The checks and the count are the same when they do not.
#[derive(Debug)]
pub(crate) struct DebugGroups {
    open: u64,
    native: bool,
}

impl DebugGroups {
    /// Returns the record of an encoder without open groups, whose groups and
    /// markers reach slang-rhi when `native` is true.
    pub(crate) fn new(native: bool) -> Self {
        Self { open: 0, native }
    }

    /// Returns the record of an encoder with `open` groups that slang-rhi has
    /// begun.
    #[cfg(test)]
    pub(crate) fn with_open(open: u64) -> Self {
        Self { open, native: true }
    }

    /// Begins a group on the encoder `encoder`.
    ///
    /// # Safety
    ///
    /// `encoder` points to a live command encoder that is not finished and
    /// has no open pass, and `self` counts the groups of that encoder.
    /// Breaking either is undefined behaviour.
    unsafe fn push(&mut self, encoder: NonNull<ICommandEncoder>, label: &Label) {
        if self.native {
            let name = label.name.as_ptr();
            let colour = &raw const label.colour;
            guard::call("ICommandEncoder::pushDebugGroup", || {
                // SAFETY: the caller guarantees the conditions on `encoder`.
                // `name` is a live C string, which slang-rhi copies, and
                // `colour` points to a live value.
                unsafe { ICommandEncoder::pushDebugGroup(encoder.as_ptr(), name, colour) }
            });
        }
        self.open += 1;
    }

    /// Ends the last open group of the encoder `encoder`, or refuses when none
    /// is open.
    ///
    /// # Safety
    ///
    /// As for [`DebugGroups::push`].
    unsafe fn pop(&mut self, encoder: NonNull<ICommandEncoder>) -> Result<()> {
        let Some(open) = self.open.checked_sub(1) else {
            return Err(Error::invalid(
                Operation::PopDebugGroup,
                "no debug group of the encoder is open",
            ));
        };
        self.open = open;
        // SAFETY: the caller guarantees the conditions on `encoder`, and a
        // group is open on it by the check above.
        unsafe { self.end_native(encoder) };
        Ok(())
    }

    /// Ends every open group of the encoder `encoder`, which finishes next.
    ///
    /// # Safety
    ///
    /// As for [`DebugGroups::push`].
    pub(crate) unsafe fn pop_all(&mut self, encoder: NonNull<ICommandEncoder>) {
        for _group in 0..mem::take(&mut self.open) {
            // SAFETY: the caller guarantees the conditions on `encoder`, and
            // the count holds one open group for each turn.
            unsafe { self.end_native(encoder) };
        }
    }

    /// Ends the last group of the encoder `encoder` in slang-rhi, when the
    /// groups reach it.
    ///
    /// # Safety
    ///
    /// As for [`DebugGroups::push`], and a group is open on the encoder.
    unsafe fn end_native(&self, encoder: NonNull<ICommandEncoder>) {
        if self.native {
            guard::call("ICommandEncoder::popDebugGroup", || {
                // SAFETY: the caller guarantees the conditions on `encoder`
                // and that a group is open on it.
                unsafe { ICommandEncoder::popDebugGroup(encoder.as_ptr()) }
            });
        }
    }

    /// Records a debug marker with the encoder `encoder`.
    ///
    /// # Safety
    ///
    /// As for [`DebugGroups::push`].
    unsafe fn insert_marker(&self, encoder: NonNull<ICommandEncoder>, label: &Label) {
        if !self.native {
            return;
        }
        let name = label.name.as_ptr();
        let colour = &raw const label.colour;
        guard::call("ICommandEncoder::insertDebugMarker", || {
            // SAFETY: the caller guarantees the conditions on `encoder`.
            // `name` is a live C string, which slang-rhi copies, and `colour`
            // points to a live value.
            unsafe { ICommandEncoder::insertDebugMarker(encoder.as_ptr(), name, colour) }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{DebugGroups, Label};
    use crate::ErrorKind;
    use crate::error::Operation;
    use crate::fake::{Event, FakeEncoder, Log};

    const RED: [f32; 3] = [1.0, 0.0, 0.0];

    fn label(name: &str) -> Label {
        Label::new(name, RED, Operation::PushDebugGroup).expect("the label is valid")
    }

    fn begin(name: &str) -> Event {
        Event::label("encoder", "pushDebugGroup", name, RED)
    }

    fn end() -> Event {
        Event::call("encoder", "popDebugGroup")
    }

    #[test]
    fn a_pop_needs_an_open_group_and_ends_one() {
        let log = Log::new();
        let encoder = FakeEncoder::create(&log, "encoder");
        let mut groups = DebugGroups::new(true);
        // SAFETY: the fake encoder is live, has no open pass, and `groups`
        // counts its groups.
        unsafe { groups.push(encoder, &label("outer")) };
        // SAFETY: as above.
        unsafe { groups.push(encoder, &label("inner")) };
        for _ in 0..2 {
            // SAFETY: as above.
            unsafe { groups.pop(encoder) }.expect("a group is open");
        }
        // SAFETY: as above.
        let error = unsafe { groups.pop(encoder) }.expect_err("no group is open");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.operation(), Operation::PopDebugGroup);
        assert_eq!(log.events(), [begin("outer"), begin("inner"), end(), end()]);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeEncoder::release_raw(encoder) };
    }

    #[test]
    fn pop_all_ends_only_the_groups_that_are_still_open() {
        let log = Log::new();
        let encoder = FakeEncoder::create(&log, "encoder");
        let mut groups = DebugGroups::new(true);
        for name in ["first", "second", "third"] {
            // SAFETY: the fake encoder is live, has no open pass, and `groups`
            // counts its groups.
            unsafe { groups.push(encoder, &label(name)) };
        }
        // SAFETY: as above.
        unsafe { groups.pop(encoder) }.expect("a group is open");
        for _ in 0..2 {
            // SAFETY: as above.
            unsafe { groups.pop_all(encoder) };
        }
        assert_eq!(
            log.events(),
            [
                begin("first"),
                begin("second"),
                begin("third"),
                end(),
                end(),
                end(),
            ]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeEncoder::release_raw(encoder) };
    }

    #[test]
    fn without_labels_nothing_reaches_the_encoder_and_the_checks_stay() {
        let log = Log::new();
        let encoder = FakeEncoder::create(&log, "encoder");
        let mut groups = DebugGroups::new(false);
        for name in ["first", "second", "third"] {
            // SAFETY: the fake encoder is live, has no open pass, and `groups`
            // counts its groups.
            unsafe { groups.push(encoder, &label(name)) };
        }
        // SAFETY: as above.
        unsafe { groups.insert_marker(encoder, &label("marker")) };
        // SAFETY: as above.
        unsafe { groups.pop(encoder) }.expect("a group is open");
        assert_eq!(groups.open, 2);
        // SAFETY: as above.
        unsafe { groups.pop_all(encoder) };
        // SAFETY: as above.
        let error = unsafe { groups.pop(encoder) }.expect_err("no group is open");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.operation(), Operation::PopDebugGroup);
        assert_eq!(log.events(), []);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeEncoder::release_raw(encoder) };
    }

    #[test]
    fn a_label_refuses_a_nul_byte_and_a_colour_outside_0_to_1() {
        let operation = Operation::InsertDebugMarker;
        for value in [0.0, 0.5, 1.0] {
            Label::new("name", [value; 3], operation).expect("in the range");
        }
        let mut errors =
            vec![Label::new("a\0b", RED, operation).expect_err("the name holds a NUL byte")];
        for value in [-0.1, 1.1, f32::INFINITY, f32::NAN] {
            errors.push(
                Label::new("name", [0.0, 0.0, value], operation).expect_err("outside the range"),
            );
        }
        for error in errors {
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), operation);
        }
    }

    #[test]
    fn a_marker_passes_its_name_and_colour() {
        let log = Log::new();
        let encoder = FakeEncoder::create(&log, "encoder");
        // SAFETY: the fake encoder is live and has no open pass.
        unsafe { DebugGroups::new(true).insert_marker(encoder, &label("marker")) };
        assert_eq!(
            log.events(),
            [Event::label("encoder", "insertDebugMarker", "marker", RED)]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeEncoder::release_raw(encoder) };
    }
}
