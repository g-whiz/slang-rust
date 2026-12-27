use std::cell::{Cell, OnceCell};
use std::time::{Duration, Instant};

use slang_rhi::{CommandEncoder, Fence, FenceDesc, SubmitDesc};

use super::device::Device;
use super::error::{Call, from_rhi};
use super::kernel::{EarlierTables, Failure, record_work};
use crate::batch::CREATE;
use crate::call::Subject;
use crate::error::{Error, ErrorKind, Result};
use crate::function::get_or_try_init;
use crate::resource_table::ResourceTable;

const SUBMIT: &str = "submit a batch";
const FOLLOW: &str = "follow a submission";

/// The command encoder of a [`crate::Batch`].
pub(crate) struct Batch {
    device: Device,
    encoder: CommandEncoder,
    /// Whether slang-rhi failed while a command was recorded, so that the
    /// encoder can hold a part of it.
    failed: bool,
    /// Whether the shaders of a recorded command reach resources through
    /// handles, which slang-rhi checks again at the submission.
    uses_heap: bool,
    /// Whether a recorded command attached a resource table, which stays
    /// attached.
    tables: EarlierTables,
}

impl Batch {
    pub(crate) fn new(device: &Device) -> Result<Self> {
        let encoder = device
            .queue()
            .create_command_encoder()
            .map_err(|error| from_rhi(CREATE, Call::Other, error))?;
        Ok(Self {
            device: device.clone(),
            encoder,
            failed: false,
            uses_heap: false,
            tables: EarlierTables::None,
        })
    }

    /// Fails with [`ErrorKind::Backend`] when slang-rhi failed while an
    /// earlier command was recorded.
    pub(crate) fn check_intact(&self, operation: &'static str) -> Result<()> {
        if !self.failed {
            return Ok(());
        }
        Err(Error::new(ErrorKind::Backend, operation).with_detail(
            "slang-rhi failed while an earlier command of the batch was recorded, so record the commands again in a new batch"
                .to_owned(),
        ))
    }

    /// Records the work of `subject` with `record`, which gets the device of
    /// the batch, where `uses_heap` tells whether its shaders reach resources
    /// through handles, and `tables` are those that `record` attaches. A
    /// failure makes every later use of the batch fail.
    pub(super) fn record(
        &mut self,
        subject: Subject<'_>,
        uses_heap: bool,
        tables: &[&ResourceTable],
        record: impl FnOnce(&Device, &mut CommandEncoder) -> std::result::Result<(), Failure>,
    ) -> Result<()> {
        let device = &self.device;
        self.uses_heap |= uses_heap;
        let recorded = record_work(
            &mut self.encoder,
            subject,
            uses_heap,
            self.tables,
            |encoder| record(device, encoder),
        );
        self.failed |= recorded.is_err();
        if !tables.is_empty() {
            self.tables = EarlierTables::Attached;
        }
        recorded
    }

    pub(super) fn device(&self) -> &Device {
        &self.device
    }

    /// Records with `record` for `operation`. A failure makes every later use
    /// of the batch fail.
    pub(super) fn attempt<R>(
        &mut self,
        operation: &'static str,
        record: impl FnOnce(&mut CommandEncoder) -> slang_rhi::Result<R>,
    ) -> Result<R> {
        let recorded = record(&mut self.encoder);
        self.failed |= recorded.is_err();
        recorded.map_err(|error| from_rhi(operation, Call::Other, error))
    }

    /// Begins a debug group.
    pub(crate) fn push_group(
        &mut self,
        name: &str,
        colour: [f32; 3],
        operation: &'static str,
    ) -> Result<()> {
        self.attempt(operation, |encoder| encoder.push_debug_group(name, colour))
    }

    /// Ends the innermost debug group.
    pub(crate) fn pop_group(&mut self) {
        self.failed |= self.encoder.pop_debug_group().is_err();
    }

    /// Submits the recorded commands, which signal the next value of the
    /// timeline of the device when it has one.
    pub(crate) fn submit(self) -> Result<Submission> {
        self.check_intact(SUBMIT)?;
        let call = if self.uses_heap {
            Call::Handles
        } else {
            Call::Other
        };
        let failed = |error| from_rhi(SUBMIT, call, error);
        let timeline = self.device.timeline();
        let fence = timeline.fence(&self.device)?;
        let commands = self.encoder.finish().map_err(failed)?;
        let signal = fence.map(|fence| (fence, timeline.next_value()));
        let desc = match signal {
            Some((fence, value)) => SubmitDesc::new().with_signal(fence, value),
            None => SubmitDesc::new(),
        };
        self.device
            .queue()
            .submit_with([commands], &desc)
            .map_err(failed)?;
        let value = signal.map(|(_, value)| value);
        Ok(Submission {
            device: self.device,
            value,
        })
    }
}

/// The one fence of a device, which each submitted batch signals with a value
/// larger than all before it.
#[derive(Default)]
pub(super) struct Timeline {
    /// The fence, or `None` on a device without fences, once a batch was
    /// submitted.
    fence: OnceCell<Option<Fence>>,
    /// The last value that a submission tried to signal, whether or not it
    /// succeeded.
    last: Cell<u64>,
}

impl Timeline {
    /// Returns the fence of `device`, which the first call creates, or `None`
    /// when slang-rhi offers none for the device.
    fn fence(&self, device: &Device) -> Result<Option<&Fence>> {
        get_or_try_init(&self.fence, || {
            match device.rhi_device().create_fence(&FenceDesc::new()) {
                Ok(fence) => Ok(Some(fence)),
                Err(error) if error.kind() == slang_rhi::ErrorKind::Unsupported => Ok(None),
                Err(error) => Err(from_rhi(SUBMIT, Call::Other, error)),
            }
        })
        .map(Option::as_ref)
    }

    fn next_value(&self) -> u64 {
        let value = self.last.get() + 1;
        self.last.set(value);
        value
    }
}

/// The value that the submission of a [`crate::Submission`] signals on the
/// timeline of its device, or `None` on a device without fences.
pub(crate) struct Submission {
    device: Device,
    value: Option<u64>,
}

impl Submission {
    pub(crate) fn is_complete(&self) -> Result<bool> {
        let (fence, value) = self.signal()?;
        has_reached(fence, value)
    }

    /// Waits for the fence and compares its value again after each wait,
    /// because a wait on Direct3D 12 can end before the fence has the value.
    pub(crate) fn wait(&self, timeout: Duration) -> Result<bool> {
        let (fence, value) = self.signal()?;
        let start = Instant::now();
        loop {
            if has_reached(fence, value)? {
                return Ok(true);
            }
            let Some(rest) = timeout.checked_sub(start.elapsed()) else {
                return Ok(false);
            };
            fence
                .wait(value, rest)
                .map_err(|error| from_rhi(FOLLOW, Call::Other, error))?;
        }
    }

    /// Returns the fence that the submission signals and the value that it
    /// signals.
    fn signal(&self) -> Result<(&Fence, u64)> {
        let fence = self.device.timeline().fence(&self.device)?;
        fence.zip(self.value).ok_or_else(|| {
            Error::new(ErrorKind::Unsupported, FOLLOW).with_detail(format!(
                "the device on {} offers no fences, which report the progress of a submission",
                self.device.adapter_name()
            ))
        })
    }
}

fn has_reached(fence: &Fence, value: u64) -> Result<bool> {
    fence
        .current_value()
        .map(|current| current >= value)
        .map_err(|error| from_rhi(FOLLOW, Call::Other, error))
}

#[cfg(test)]
mod tests;
