use std::cell::Cell;
use std::mem::ManuallyDrop;
use std::ptr::{self, NonNull};
use std::time::Duration;

use slang_rhi_sys::{IDevice, IFence};

use crate::device::{Device, DeviceType};
use crate::error::{self, Error, Operation, Result};
use crate::guard;
use crate::owned::Owned;

/// The value that Direct3D 12 reports for every fence of a removed device,
/// so no fence of that API can use it as a value of its own.
const REMOVED_DEVICE_VALUE: u64 = u64::MAX;

/// The largest difference on Vulkan between the current value of a fence and a
/// value that a submission signals or waits for.
///
/// Vulkan lets a device limit the difference between a value and the current
/// value, and between a value and that of any pending operation on the same
/// semaphore, to 2^31 - 1 or more. slang-rhi does not report the limit of the
/// device. Two values that are each at most this far from one current value
/// are less than 2^31 - 1 apart.
const MAX_VALUE_DIFFERENCE: u64 = 0x3FFF_FFFF;

/// The largest difference on Vulkan between two values of a fence that
/// pending submissions use, which every Vulkan device allows.
const MAX_PENDING_DIFFERENCE: u64 = 0x7FFF_FFFF;

/// The description of a fence that [`Device::create_fence`] creates.
///
/// # Examples
///
/// This example describes a fence that starts at the value 10:
///
/// ```
/// use slang_rhi::FenceDesc;
///
/// let desc = FenceDesc::new().with_initial_value(10);
/// assert_ne!(desc, FenceDesc::default());
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct FenceDesc {
    initial_value: u64,
}

impl FenceDesc {
    /// Creates the description of a fence with the initial value 0.
    ///
    /// # Examples
    ///
    /// See the example of [`FenceDesc`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the description with the value that the fence has when it is
    /// created.
    ///
    /// # Examples
    ///
    /// See the example of [`FenceDesc`].
    ///
    /// # Platform support
    ///
    /// On Direct3D 12, [`Device::create_fence`] refuses [`u64::MAX`], because
    /// every fence of a removed device has that value there.
    #[must_use]
    pub fn with_initial_value(mut self, initial_value: u64) -> Self {
        self.initial_value = initial_value;
        self
    }

    fn to_raw(&self) -> slang_rhi_sys::FenceDesc {
        slang_rhi_sys::FenceDesc {
            structType: slang_rhi_sys::StructType::FenceDesc,
            next: ptr::null(),
            initialValue: self.initial_value,
            isShared: false,
            label: ptr::null(),
        }
    }
}

/// A fence of a device, a counter that the queue raises when it has run a
/// submission.
///
/// Use a fence to wait for one submission instead of the whole queue, or to
/// ask how far the queue has come. Create one with [`Device::create_fence`],
/// name it in a [`SubmitDesc`] with a value to signal, and submit with
/// [`CommandQueue::submit_with`](crate::CommandQueue::submit_with). The fence
/// reaches the value once the device has run the submission. The value of a
/// fence only grows, so one fence serves any number of submissions.
///
/// A fence holds its [`Device`], so the device lives at least as long as the
/// fence. It has no [`Clone`], because it records the submissions that use it.
///
/// Dropping a fence that a submission has signalled or waited for blocks
/// until the queue has finished every submission that it received, even when
/// the fence has reached its last value, because the graphics API forbids
/// destroying a fence that a submission still uses. Call
/// [`CommandQueue::wait_on_host`](crate::CommandQueue::wait_on_host) before the
/// drop to make this wait explicit, and keep one fence for many submissions to
/// avoid it. When the wait fails, the fence is never freed. The wait also ends
/// when the device is lost, on Vulkan with an error. This follows from the
/// rules of the graphics APIs and was not observed.
///
/// A fence is neither [`Send`] nor [`Sync`], because slang-rhi documents no
/// rule for the use of its objects from several threads.
///
/// # Examples
///
/// See the example of
/// [`CommandQueue::submit_with`](crate::CommandQueue::submit_with).
///
/// A fence cannot move to another thread, so this example does not compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_rhi::Fence>();
/// ```
///
/// It cannot be shared between threads either, so this example does not
/// compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_rhi::Fence>();
/// ```
#[derive(Debug)]
pub struct Fence {
    timeline: Timeline,
    device: Device,
}

impl Device {
    /// Creates a fence with the description `desc`.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandQueue::submit_with`](crate::CommandQueue::submit_with).
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unsupported`](crate::ErrorKind::Unsupported), before any
    /// call into slang-rhi, on a device of the type
    /// [`DeviceType::Cuda`](crate::DeviceType::Cuda), and also when a Vulkan
    /// device lacks the feature `timelineSemaphore`. Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before any call into slang-rhi, for the initial value [`u64::MAX`] on
    /// Direct3D 12. Returns the error that slang-rhi reports for the creation
    /// otherwise.
    ///
    /// # Platform support
    ///
    /// A CUDA device offers no fences, because slang-rhi raises a fence there
    /// before the device has run the submission.
    pub fn create_fence(&self, desc: &FenceDesc) -> Result<Fence> {
        let device_type = self.info().device_type();
        error::check_device_type(device_type, Operation::CreateFence)?;
        check_value(device_type, desc.initial_value, Operation::CreateFence)?;
        // SAFETY: the device is live while `self` lives.
        let raw = unsafe { create(self.as_non_null(), desc) }?;
        Ok(Fence {
            timeline: Timeline::new(raw, device_type),
            device: self.clone(),
        })
    }
}

impl Fence {
    /// Returns the value that the fence has reached.
    ///
    /// The call does not wait. The value tells how far the fence has come and
    /// no more. It does not prove that the device has stopped using the
    /// resources of a submission, for which
    /// [`CommandQueue::wait_on_host`](crate::CommandQueue::wait_on_host) is the
    /// call.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandQueue::submit_with`](crate::CommandQueue::submit_with).
    ///
    /// # Errors
    ///
    /// Returns the error that slang-rhi reports for the read. On Direct3D 12,
    /// returns an error of kind
    /// [`ErrorKind::Failed`](crate::ErrorKind::Failed) when the device was
    /// removed, such as after a reset of the driver, because its fences no
    /// longer tell how far the queue has come.
    pub fn current_value(&self) -> Result<u64> {
        self.timeline.current_value(Operation::GetFenceValue)
    }

    /// Waits until the fence has reached `value` or `timeout` has passed, and
    /// returns whether the fence has reached `value`.
    ///
    /// A timeout of more nanoseconds than a `u64` holds, such as
    /// [`Duration::MAX`], sets no limit.
    ///
    /// [`Fence::current_value`] is the authority on the value that the fence
    /// has reached. Read it when the program must not go on too early, because a
    /// wait can report a value too early on Direct3D 12, as the section
    /// "Platform support" states. Both calls return an error, and never a
    /// reached value, for a removed device of Direct3D 12.
    ///
    /// # Examples
    ///
    /// See the example of
    /// [`CommandQueue::submit_with`](crate::CommandQueue::submit_with).
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::InvalidArgument`](crate::ErrorKind::InvalidArgument),
    /// before the wait, when `value` is greater than both the current value of
    /// the fence and the last value that a successful submission signals,
    /// because nothing would end the wait. Returns the error that slang-rhi
    /// reports for the read of the current value or for the wait, and the error
    /// of [`Fence::current_value`] when the device was removed before or during
    /// the wait. A timeout is not an error.
    ///
    /// # Platform support
    ///
    /// On Direct3D 12, slang-rhi counts the timeout in whole milliseconds and
    /// drops the rest, and a timeout of more than about 49 days can end much
    /// earlier. After a wait that timed out, a later wait for a higher value
    /// can return `true` before the fence has reached that value. These limits
    /// were read in the source of slang-rhi and not observed.
    ///
    /// On the CPU device, a finite timeout of centuries can report a value that
    /// the fence has already reached as not reached, because slang-rhi adds the
    /// timeout to the time of the clock in signed 64 bits. [`Duration::MAX`]
    /// works.
    pub fn wait(&self, value: u64, timeout: Duration) -> Result<bool> {
        // SAFETY: the device is live while `self` lives, and it created the
        // fence.
        unsafe {
            self.timeline
                .wait(self.device.as_non_null(), value, timeout)
        }
    }
}

impl Drop for Fence {
    fn drop(&mut self) {
        self.timeline.retire(|| self.device.queue()?.wait_on_host());
    }
}

/// The fences that a submission waits for and signals, each with a value,
/// for [`CommandQueue::submit_with`](crate::CommandQueue::submit_with).
///
/// The description borrows its fences. It is neither [`Send`] nor [`Sync`],
/// because a [`Fence`] is neither.
///
/// # Examples
///
/// This function describes a submission that waits for `value`, which an
/// earlier one signals, and that signals the next value:
///
/// ```
/// use slang_rhi::{Fence, SubmitDesc};
///
/// fn after(fence: &Fence, value: u64) -> SubmitDesc<'_> {
///     SubmitDesc::new()
///         .with_wait(fence, value)
///         .with_signal(fence, value + 1)
/// }
/// # let _ = after;
/// ```
#[derive(Clone, Debug, Default)]
pub struct SubmitDesc<'a> {
    waits: Vec<FenceUse<'a>>,
    signals: Vec<FenceUse<'a>>,
}

impl<'a> SubmitDesc<'a> {
    /// Creates the description of a submission that uses no fence.
    ///
    /// # Examples
    ///
    /// See the example of [`SubmitDesc`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the description with one more fence to wait for: the
    /// submission waits on the device until `fence` has reached `value`.
    ///
    /// The value must be one that the fence has reached or one that an earlier
    /// successful submission signals.
    ///
    /// # Examples
    ///
    /// See the example of [`SubmitDesc`].
    ///
    /// # Platform support
    ///
    /// On Vulkan, a value that the fence has reached must also be at most
    /// 1073741823 below its current value.
    ///
    /// On Vulkan, slang-rhi names the end of the pipeline as the stage that
    /// waits, and Vulkan then guarantees no order between the fence and the
    /// commands of the submission. Where the order matters, wait on the host
    /// with [`Fence::wait`] before the submission.
    #[must_use]
    pub fn with_wait(mut self, fence: &'a Fence, value: u64) -> Self {
        self.waits.push(FenceUse::new(fence, value));
        self
    }

    /// Returns the description with one more fence to signal: `fence` reaches
    /// `value` once the device has run the submission.
    ///
    /// The value must be greater than the current value of the fence, and
    /// greater than every value that an earlier submission tried to signal,
    /// even one that failed. A submission can signal a fence only once.
    ///
    /// [`CommandQueue::submit_with`](crate::CommandQueue::submit_with) reads
    /// the current value once, before it submits. It does not see a signal
    /// that another API makes on the same fence after that read, so the check
    /// narrows such a race and does not close it.
    ///
    /// # Examples
    ///
    /// See the example of [`SubmitDesc`].
    ///
    /// # Platform support
    ///
    /// On Vulkan, the value must also be at most 1073741823 above the current
    /// value of the fence. On Direct3D 12, it cannot be [`u64::MAX`], which
    /// every fence of a removed device has there.
    #[must_use]
    pub fn with_signal(mut self, fence: &'a Fence, value: u64) -> Self {
        self.signals.push(FenceUse::new(fence, value));
        self
    }

    /// Checks that a queue of `device` can wait for and signal the fences.
    pub(crate) fn check(&self, device: NonNull<IDevice>) -> Result<()> {
        for used in self.waits.iter().chain(&self.signals) {
            error::check_device(used.device, device, "a fence", Operation::Submit)?;
        }
        for (index, signal) in self.signals.iter().enumerate() {
            if self
                .signals
                .iter()
                .take(index)
                .any(|earlier| ptr::eq(earlier.timeline, signal.timeline))
            {
                return Err(Error::invalid(
                    Operation::Submit,
                    "a fence appears more than once among the fences to signal",
                ));
            }
            signal.timeline.check_signal(signal.value)?;
        }
        for wait in &self.waits {
            wait.timeline.check_submitted_wait(wait.value)?;
        }
        Ok(())
    }

    /// Waits with `wait_on_host` until the queue has run every submission when
    /// a value of the description is too far above a value that an earlier
    /// submission waited for and may still wait for, which only Vulkan limits.
    ///
    /// The checks of [`SubmitDesc::check`] bound each value by the current
    /// value of its fence. They do not bound the distance to a wait that was
    /// checked at an earlier current value and is still pending.
    pub(crate) fn make_room(&self, wait_on_host: impl FnOnce() -> Result<()>) -> Result<()> {
        let uses = || self.waits.iter().chain(&self.signals);
        if uses().any(|used| used.timeline.is_too_far_above_a_wait(used.value)) {
            wait_on_host()?;
            for used in uses() {
                used.timeline.lowest_wait.set(None);
            }
        }
        Ok(())
    }

    /// Records in each fence that a submission uses it, for the call right
    /// before the native submission, which can use a fence even when it
    /// fails.
    pub(crate) fn mark_attempted(&self) {
        for wait in &self.waits {
            let timeline = wait.timeline;
            timeline.used.set(true);
            let lowest = timeline.lowest_wait.get();
            timeline.lowest_wait.set(Some(
                lowest.map_or(wait.value, |lowest| lowest.min(wait.value)),
            ));
        }
        for signal in &self.signals {
            signal.timeline.used.set(true);
            signal.timeline.attempted.set(Some(signal.value));
        }
    }

    /// Records in each fence to signal that the submission succeeded.
    pub(crate) fn mark_submitted(&self) {
        for signal in &self.signals {
            signal.timeline.submitted.set(Some(signal.value));
        }
    }

    /// Returns the fences to wait for and their values, as the parallel
    /// arrays of slang-rhi.
    pub(crate) fn raw_waits(&self) -> (Vec<*mut IFence>, Vec<u64>) {
        raw_uses(&self.waits)
    }

    /// Returns the fences to signal and their values, as the parallel arrays
    /// of slang-rhi.
    pub(crate) fn raw_signals(&self) -> (Vec<*mut IFence>, Vec<u64>) {
        raw_uses(&self.signals)
    }
}

fn raw_uses(uses: &[FenceUse<'_>]) -> (Vec<*mut IFence>, Vec<u64>) {
    uses.iter()
        .map(|used| (used.timeline.raw.as_ptr(), used.value))
        .unzip()
}

/// A fence of `device` with the value that a submission waits for or
/// signals.
#[derive(Clone, Copy, Debug)]
struct FenceUse<'a> {
    timeline: &'a Timeline,
    device: NonNull<IDevice>,
    value: u64,
}

impl<'a> FenceUse<'a> {
    fn new(fence: &'a Fence, value: u64) -> Self {
        Self {
            timeline: &fence.timeline,
            device: fence.device.as_non_null(),
            value,
        }
    }
}

/// A native fence of a device of the type `device_type` with the record of the
/// submissions that use it.
///
/// `attempted` is the last value that a submission tried to signal, and
/// `submitted` the last one of a successful submission. `used` says whether
/// any submission, also a failed one, signalled the fence or waited for it.
/// `lowest_wait` is the lowest value that a submission waited for since the
/// crate last emptied the queue in [`SubmitDesc::make_room`] for the fence.
#[derive(Debug)]
struct Timeline {
    raw: Owned<IFence>,
    device_type: DeviceType,
    attempted: Cell<Option<u64>>,
    submitted: Cell<Option<u64>>,
    used: Cell<bool>,
    lowest_wait: Cell<Option<u64>>,
}

impl Timeline {
    fn new(raw: Owned<IFence>, device_type: DeviceType) -> Self {
        Self {
            raw,
            device_type,
            attempted: Cell::new(None),
            submitted: Cell::new(None),
            used: Cell::new(false),
            lowest_wait: Cell::new(None),
        }
    }

    /// Returns the current value of the fence, or an error when it is the one
    /// of a removed device.
    fn current_value(&self, operation: Operation) -> Result<u64> {
        // SAFETY: `self` owns a reference to the fence, so it is live.
        let value = unsafe { read_value(self.raw.as_non_null(), operation) }?;
        if is_removed_device_value(self.device_type, value) {
            return Err(Error::failed(
                operation,
                "the fence has the value of a removed device",
            ));
        }
        Ok(value)
    }

    /// Waits until the fence has reached `value` or `timeout` has passed, and
    /// returns whether the fence has reached `value`.
    ///
    /// Direct3D 12 completes every fence of a removed device, so a wait that
    /// succeeds there counts only when the fence still has a value of its own.
    ///
    /// # Safety
    ///
    /// `device` points to the live device that created the fence. Breaking this
    /// is undefined behaviour.
    unsafe fn wait(&self, device: NonNull<IDevice>, value: u64, timeout: Duration) -> Result<bool> {
        let operation = Operation::WaitForFence;
        self.check_wait(value, operation)?;
        // SAFETY: the caller guarantees that `device` is live and created the
        // fence, which is live while `self` lives.
        let reached = unsafe { wait_for(device, self.raw.as_non_null(), value, timeout) }?;
        if reached && self.device_type == DeviceType::D3d12 {
            self.current_value(operation)?;
        }
        Ok(reached)
    }

    /// Returns whether the graphics API limits the distance between the values
    /// of a fence, which only Vulkan does.
    fn limits_distance(&self) -> bool {
        self.device_type == DeviceType::Vulkan
    }

    /// Checks that a submission can signal `value`.
    fn check_signal(&self, value: u64) -> Result<()> {
        let refuse = |detail: String| Err(Error::invalid(Operation::Submit, detail));
        let current = self.current_value(Operation::Submit)?;
        check_value(self.device_type, value, Operation::Submit)?;
        if value <= current {
            return refuse(format!(
                "the value {value} to signal is not greater than the current value {current} of the fence"
            ));
        }
        if let Some(attempted) = self.attempted.get()
            && value <= attempted
        {
            return refuse(format!(
                "the value {value} to signal is not greater than the value {attempted} of an earlier submission"
            ));
        }
        if self.limits_distance() && value - current > MAX_VALUE_DIFFERENCE {
            return refuse(format!(
                "the value {value} to signal is more than {MAX_VALUE_DIFFERENCE} above the current value {current} of the fence"
            ));
        }
        Ok(())
    }

    /// Checks that the fence has reached `value` or that a successful
    /// submission signals it, and returns the current value.
    ///
    /// Nothing would end a wait for another value.
    fn check_wait(&self, value: u64, operation: Operation) -> Result<u64> {
        let current = self.current_value(operation)?;
        if value > current && Some(value) > self.submitted.get() {
            return Err(Error::invalid(
                operation,
                format!(
                    "the fence is at the value {current}, and no submission signals the value {value}"
                ),
            ));
        }
        Ok(current)
    }

    /// Checks that a submission can wait for `value`.
    fn check_submitted_wait(&self, value: u64) -> Result<()> {
        let current = self.check_wait(value, Operation::Submit)?;
        if self.limits_distance() && current.saturating_sub(value) > MAX_VALUE_DIFFERENCE {
            return Err(Error::invalid(
                Operation::Submit,
                format!(
                    "the value {value} to wait for is more than {MAX_VALUE_DIFFERENCE} below the current value {current} of the fence"
                ),
            ));
        }
        Ok(())
    }

    /// Returns whether `value` is further above a value that a pending
    /// submission may wait for than Vulkan allows.
    fn is_too_far_above_a_wait(&self, value: u64) -> bool {
        self.limits_distance()
            && self
                .lowest_wait
                .get()
                .is_some_and(|lowest| value.saturating_sub(lowest) > MAX_PENDING_DIFFERENCE)
    }

    /// Prepares the release of the fence: when a submission used it, waits
    /// with `wait_on_host` until the queue has run every submission, and
    /// leaks a reference when that fails.
    ///
    /// slang-rhi keeps no reference to a fence that a submission uses, and
    /// Vulkan destroys its semaphore with the last reference. A reached value
    /// does not show that every submission that uses the fence has finished.
    fn retire(&self, wait_on_host: impl FnOnce() -> Result<()>) {
        if self.used.get() && wait_on_host().is_err() {
            let _leaked = ManuallyDrop::new(self.raw.clone());
        }
    }
}

/// Returns whether `value` is the one that a fence has when its device was
/// removed. No other graphics API than Direct3D 12 has such a value.
fn is_removed_device_value(device_type: DeviceType, value: u64) -> bool {
    device_type == DeviceType::D3d12 && value == REMOVED_DEVICE_VALUE
}

/// Checks that a program can give a fence of a device of the type
/// `device_type` the value `value`.
fn check_value(device_type: DeviceType, value: u64, operation: Operation) -> Result<()> {
    if is_removed_device_value(device_type, value) {
        return Err(Error::invalid(
            operation,
            format!(
                "Direct3D 12 keeps the value {value} for the fences of a removed device, so no fence can be given it"
            ),
        ));
    }
    Ok(())
}

/// Creates a fence of `device`.
///
/// # Safety
///
/// `device` points to a live device. Breaking this is undefined behaviour.
unsafe fn create(device: NonNull<IDevice>, desc: &FenceDesc) -> Result<Owned<IFence>> {
    let raw_desc = desc.to_raw();
    let device = device.as_ptr();
    let mut out: *mut IFence = ptr::null_mut();
    let result = guard::call("IDevice::createFence", || {
        // SAFETY: the caller guarantees that `device` is live, `raw_desc` is a
        // live descriptor with every field written, and `out` is a live
        // out-pointer.
        unsafe { IDevice::createFence(device, &raw const raw_desc, &raw mut out) }
    });
    error::check(Operation::CreateFence, result, None)?;
    // SAFETY: the call succeeded, and slang-rhi returns the fence with one
    // reference added for the caller.
    unsafe { Owned::adopt(out) }.ok_or_else(|| Error::null(Operation::CreateFence))
}

/// Reads the current value of `fence` for `operation`.
///
/// # Safety
///
/// `fence` points to a live fence. Breaking this is undefined behaviour.
unsafe fn read_value(fence: NonNull<IFence>, operation: Operation) -> Result<u64> {
    let mut value = 0;
    let result = guard::call("IFence::getCurrentValue", || {
        // SAFETY: the caller guarantees that `fence` is live, and `value` is a
        // live out-pointer.
        unsafe { IFence::getCurrentValue(fence.as_ptr(), &raw mut value) }
    });
    error::check(operation, result, None)?;
    Ok(value)
}

/// Waits until `fence` has reached `value` or `timeout` has passed, and
/// returns whether slang-rhi reports the value as reached.
///
/// # Safety
///
/// `device` points to a live device, and `fence` to a live fence that it
/// created. Breaking either is undefined behaviour.
unsafe fn wait_for(
    device: NonNull<IDevice>,
    fence: NonNull<IFence>,
    value: u64,
    timeout: Duration,
) -> Result<bool> {
    let timeout = u64::try_from(timeout.as_nanos()).unwrap_or(u64::MAX);
    let mut fence = fence.as_ptr();
    let result = guard::call("IDevice::waitForFences", || {
        // SAFETY: the caller guarantees that `device` is live and created the
        // live `fence`. The call reads one fence and one value, which both
        // live through it.
        unsafe {
            IDevice::waitForFences(
                device.as_ptr(),
                1,
                &raw mut fence,
                &raw const value,
                true,
                timeout,
            )
        }
    });
    error::check_wait(Operation::WaitForFence, result)
}

#[cfg(test)]
mod tests {
    use std::mem::ManuallyDrop;
    use std::ptr::NonNull;
    use std::time::Duration;

    use slang_rhi_sys::{ICommandQueue, IDevice, IFence};

    use super::{FenceDesc, FenceUse, SubmitDesc, Timeline, check_value, create, wait_for};
    use crate::ErrorKind;
    use crate::command::{submit_recorded, wait_for_queue};
    use crate::device::DeviceType;
    use crate::error::{Operation, Result};
    use crate::fake::{Event, FakeCommandBuffer, FakeDevice, FakeFence, FakeQueue, Log};
    use crate::owned::Owned;
    use crate::resource_table::SubmittedViews;

    const FAR: u64 = 1_073_741_823;

    fn assert_send_sync<T: Send + Sync + 'static>() {}

    #[test]
    fn the_description_of_a_fence_is_send_and_sync() {
        assert_send_sync::<FenceDesc>();
    }

    /// Returns a device pointer that no call dereferences.
    fn device(address: usize) -> NonNull<IDevice> {
        NonNull::new(std::ptr::without_provenance_mut(address)).expect("non-zero")
    }

    /// Returns a fence of a Vulkan device, whose rules are the strictest.
    fn timeline(log: &Log, name: &'static str, value: u64) -> (NonNull<IFence>, Timeline) {
        timeline_on(DeviceType::Vulkan, log, name, value)
    }

    fn timeline_on(
        device_type: DeviceType,
        log: &Log,
        name: &'static str,
        value: u64,
    ) -> (NonNull<IFence>, Timeline) {
        let raw = FakeFence::create(log, name, value);
        // SAFETY: the new fake fence carries one reference, which `adopt`
        // takes.
        let owned = unsafe { Owned::adopt(raw.as_ptr()) }.expect("non-null");
        (raw, Timeline::new(owned, device_type))
    }

    fn used(timeline: &Timeline, value: u64) -> FenceUse<'_> {
        FenceUse {
            timeline,
            device: device(8),
            value,
        }
    }

    fn signal(timeline: &Timeline, value: u64) -> SubmitDesc<'_> {
        SubmitDesc {
            waits: Vec::new(),
            signals: vec![used(timeline, value)],
        }
    }

    fn wait(timeline: &Timeline, value: u64) -> SubmitDesc<'_> {
        SubmitDesc {
            waits: vec![used(timeline, value)],
            signals: Vec::new(),
        }
    }

    /// Returns `queue` as an owning pointer that never releases the reference of
    /// the test.
    fn lent(queue: NonNull<ICommandQueue>) -> ManuallyDrop<Owned<ICommandQueue>> {
        // SAFETY: the test passes a live fake queue and keeps its reference,
        // which the pointer that is never dropped does not release.
        let queue = unsafe { Owned::adopt(queue.as_ptr()) }.expect("non-null");
        ManuallyDrop::new(queue)
    }

    /// Checks `desc` and submits it without a command buffer.
    fn submit(queue: NonNull<ICommandQueue>, desc: &SubmitDesc<'_>) -> Result<()> {
        desc.check(device(8))?;
        let queue = lent(queue);
        let views = SubmittedViews::default();
        // SAFETY: the fake queue is live, no command buffer is passed, and the
        // description passed its check.
        unsafe { submit_recorded(&queue, Vec::new(), Vec::new(), &views, desc) }
    }

    fn assert_refused(desc: &SubmitDesc<'_>, reason: &str) {
        let error = desc.check(device(8)).expect_err(reason);
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{reason}");
        assert_eq!(error.operation(), Operation::Submit, "{reason}");
        assert_eq!(
            error.to_string(),
            format!("cannot submit command buffers: {reason}")
        );
    }

    fn retire(timeline: Timeline, queue: NonNull<ICommandQueue>) {
        // SAFETY: the test passes a live fake queue.
        timeline.retire(|| unsafe { wait_for_queue(queue) });
        drop(timeline);
    }

    /// Returns the last `count` events of `log`.
    fn last(log: &Log, count: usize) -> Vec<Event> {
        let events = log.events();
        events[events.len() - count..].to_vec()
    }

    #[test]
    fn create_passes_the_initial_value_and_adopts_the_fence() {
        let log = Log::new();
        let native = FakeDevice::create(&log, "device");
        // SAFETY: the fake device is live.
        let raw = unsafe { create(native, &FenceDesc::new().with_initial_value(7)) }
            .expect("the device creates the fence");
        let fence = Timeline::new(raw, DeviceType::Vulkan);
        assert_eq!(
            fence
                .current_value(Operation::GetFenceValue)
                .expect("the fence is read"),
            7
        );
        drop(fence);
        assert_eq!(
            log.events(),
            [
                Event::create_fence("device", 7, false),
                Event::call("fence", "getCurrentValue"),
                Event::release("fence", 0),
                Event::freed("fence"),
            ]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeDevice::release_raw(native) };
    }

    #[test]
    fn a_failed_or_null_creation_of_a_fence_is_an_error() {
        let log = Log::new();
        let native = FakeDevice::create(&log, "device");
        for answer in [
            FakeDevice::answer_creations_with_failure,
            FakeDevice::answer_creations_with_null,
        ] {
            answer(native);
            // SAFETY: the fake device is live.
            let error = unsafe { create(native, &FenceDesc::new()) }.expect_err("no fence");
            assert_eq!(error.kind(), ErrorKind::Failed);
            assert_eq!(error.operation(), Operation::CreateFence);
        }
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeDevice::release_raw(native) };
    }

    #[test]
    fn the_fences_and_values_reach_the_native_submission_with_the_command_buffers() {
        let log = Log::new();
        let queue = FakeQueue::create(&log, "queue");
        let (_, first) = timeline(&log, "first", 5);
        let (_, second) = timeline(&log, "second", 0);
        let commands = FakeCommandBuffer::create(&log, "commands");
        // SAFETY: the fake command buffer is live, and its one reference
        // passes to the owning pointer.
        let commands = unsafe { Owned::adopt(commands.as_ptr()) }.expect("non-null");
        let desc = SubmitDesc {
            waits: vec![used(&first, 4), used(&second, 0)],
            signals: vec![used(&second, 9), used(&first, 6)],
        };
        desc.check(device(8)).expect("the fences are valid");
        let before = log.events().len();
        // SAFETY: the fake queue is live, the fake command buffer has no
        // device that the queue checks, and the description passed its check.
        unsafe {
            submit_recorded(
                &lent(queue),
                vec![commands],
                Vec::new(),
                &SubmittedViews::default(),
                &desc,
            )
        }
        .expect("the queue receives the work");
        assert_eq!(
            log.events()[before..],
            [
                Event::submit_fences(
                    "queue",
                    &[("first", 4), ("second", 0)],
                    &[("second", 9), ("first", 6)]
                ),
                Event::add_ref("commands", 2),
                Event::submit("queue", &["commands"]),
                Event::release("commands", 1),
            ]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeQueue::release_raw(queue) };
    }

    #[test]
    fn a_fence_of_another_device_is_refused_to_wait_for_and_to_signal() {
        let log = Log::new();
        let (_, fence) = timeline(&log, "fence", 0);
        for desc in [wait(&fence, 0), signal(&fence, 1)] {
            let error = desc.check(device(16)).expect_err("another device");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(error.operation(), Operation::Submit);
            assert!(
                error
                    .to_string()
                    .ends_with("a fence belongs to another device"),
                "{error}"
            );
        }
        assert_eq!(log.events(), []);
    }

    #[test]
    fn a_fence_to_signal_twice_is_refused() {
        let log = Log::new();
        let (_, fence) = timeline(&log, "fence", 0);
        let desc = SubmitDesc {
            waits: Vec::new(),
            signals: vec![used(&fence, 1), used(&fence, 2)],
        };
        assert_refused(
            &desc,
            "a fence appears more than once among the fences to signal",
        );
    }

    #[test]
    fn a_value_to_signal_is_above_the_current_value_by_at_most_the_limit_of_vulkan() {
        let log = Log::new();
        let (raw, fence) = timeline(&log, "fence", 5);
        assert_refused(
            &signal(&fence, 5),
            "the value 5 to signal is not greater than the current value 5 of the fence",
        );
        assert_refused(
            &signal(&fence, 5 + FAR + 1),
            "the value 1073741829 to signal is more than 1073741823 above the current value 5 of the fence",
        );
        for value in [6, 5 + FAR] {
            signal(&fence, value)
                .check(device(8))
                .expect("within the limit");
        }
        FakeFence::set_value(raw, 6);
        assert_refused(
            &signal(&fence, 6),
            "the value 6 to signal is not greater than the current value 6 of the fence",
        );
    }

    #[test]
    fn a_value_to_wait_for_is_reached_or_submitted_and_below_the_current_value_by_at_most_the_limit_of_vulkan()
     {
        let log = Log::new();
        let queue = FakeQueue::create(&log, "queue");
        let (raw, fence) = timeline(&log, "fence", 1);
        submit(queue, &wait(&fence, 1)).expect("the fence has the value");
        let own = SubmitDesc {
            waits: vec![used(&fence, 2)],
            signals: vec![used(&fence, 2)],
        };
        let reason = "the fence is at the value 1, and no submission signals the value 2";
        assert_refused(&wait(&fence, 2), reason);
        assert_refused(&own, reason);
        submit(queue, &signal(&fence, 3)).expect("the value is new");
        for value in [2, 3] {
            submit(queue, &wait(&fence, value)).expect("a submission signals it");
        }
        assert_refused(
            &wait(&fence, 4),
            "the fence is at the value 1, and no submission signals the value 4",
        );
        FakeFence::set_value(raw, FAR + 10);
        submit(queue, &wait(&fence, 10)).expect("at the limit");
        assert_refused(
            &wait(&fence, 9),
            "the value 9 to wait for is more than 1073741823 below the current value 1073741833 of the fence",
        );
        fence
            .check_wait(9, Operation::WaitForFence)
            .expect("a wait on the host has no lower limit");
        let error = fence
            .check_wait(FAR + 11, Operation::WaitForFence)
            .expect_err("no submission signals it");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(error.operation(), Operation::WaitForFence);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeQueue::release_raw(queue) };
    }

    /// Submits a wait for the value 0 of a fence at 0, and raises the fence to
    /// `FAR` and then to `2 * FAR` with a submission for each.
    fn advance_past_a_wait(log: &Log, queue: NonNull<ICommandQueue>) -> Timeline {
        let (raw, fence) = timeline(log, "fence", 0);
        submit(queue, &wait(&fence, 0)).expect("the fence has the value");
        for value in [FAR, 2 * FAR] {
            submit(queue, &signal(&fence, value)).expect("within the limit");
            FakeFence::set_value(raw, value);
        }
        fence
    }

    /// Returns how often the queue was waited for.
    fn queue_waits(log: &Log) -> usize {
        let wait = Event::call("queue", "waitOnHost");
        log.events().iter().filter(|event| **event == wait).count()
    }

    #[test]
    fn a_signal_too_far_above_an_earlier_wait_empties_the_queue_before_the_submission() {
        let log = Log::new();
        let queue = FakeQueue::create(&log, "queue");
        let fence = advance_past_a_wait(&log, queue);
        submit(queue, &signal(&fence, 0x7FFF_FFFF)).expect("at the limit");
        assert_eq!(queue_waits(&log), 0);
        submit(queue, &signal(&fence, 0x8000_0000)).expect("the queue is emptied");
        assert_eq!(
            last(&log, 3),
            [
                Event::call("queue", "waitOnHost"),
                Event::submit_fences("queue", &[], &[("fence", 0x8000_0000)]),
                Event::submit("queue", &[]),
            ]
        );
        submit(queue, &signal(&fence, 3 * FAR)).expect("no earlier wait is left");
        assert_eq!(queue_waits(&log), 1);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeQueue::release_raw(queue) };
    }

    #[test]
    fn a_wait_too_far_above_an_earlier_wait_empties_the_queue_and_becomes_the_lowest() {
        let log = Log::new();
        let queue = FakeQueue::create(&log, "queue");
        let current = 0x8000_0000;
        let (_, fence) = timeline(&log, "fence", current);
        fence.lowest_wait.set(Some(0));
        submit(queue, &wait(&fence, current)).expect("the queue is emptied");
        assert_eq!(queue_waits(&log), 1);
        assert_eq!(fence.lowest_wait.get(), Some(current));
        submit(queue, &wait(&fence, current - 5)).expect("a lower value");
        submit(queue, &wait(&fence, current)).expect("a higher value");
        assert_eq!(fence.lowest_wait.get(), Some(current - 5));
        assert_eq!(queue_waits(&log), 1);
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeQueue::release_raw(queue) };
    }

    #[test]
    fn a_failed_wait_to_empty_the_queue_submits_nothing_and_keeps_the_value_free() {
        let log = Log::new();
        let queue = FakeQueue::create(&log, "queue");
        let fence = advance_past_a_wait(&log, queue);
        FakeQueue::answer_waits_with_failure(queue);
        let error = submit(queue, &signal(&fence, 3 * FAR)).expect_err("the wait fails");
        assert_eq!(error.kind(), ErrorKind::Failed);
        assert_eq!(error.operation(), Operation::WaitOnHost);
        assert_eq!(last(&log, 1), [Event::call("queue", "waitOnHost")]);
        assert_eq!(fence.attempted.get(), Some(2 * FAR));
        assert_eq!(fence.lowest_wait.get(), Some(0));
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeQueue::release_raw(queue) };
    }

    #[test]
    fn a_failed_submission_that_waits_counts_as_a_pending_wait() {
        let log = Log::new();
        let queue = FakeQueue::create(&log, "queue");
        FakeQueue::answer_submits_with_failure(queue);
        let (_, fence) = timeline(&log, "fence", 3);
        submit(queue, &wait(&fence, 2)).expect_err("the queue refuses it");
        assert_eq!(fence.lowest_wait.get(), Some(2));
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeQueue::release_raw(queue) };
    }

    #[test]
    fn a_failed_submission_uses_up_its_value_and_signals_nothing() {
        let log = Log::new();
        let queue = FakeQueue::create(&log, "queue");
        let (_, fence) = timeline(&log, "fence", 0);
        submit(queue, &signal(&fence, 1)).expect("the queue receives it");
        FakeQueue::answer_submits_with_failure(queue);
        let error = submit(queue, &signal(&fence, 5)).expect_err("the queue refuses it");
        assert_eq!(error.kind(), ErrorKind::Failed);
        assert_refused(
            &signal(&fence, 5),
            "the value 5 to signal is not greater than the value 5 of an earlier submission",
        );
        assert_refused(
            &wait(&fence, 5),
            "the fence is at the value 0, and no submission signals the value 5",
        );
        wait(&fence, 1)
            .check(device(8))
            .expect("the first submission signals it");
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeQueue::release_raw(queue) };
    }

    #[test]
    fn a_failed_read_of_the_current_value_refuses_the_submission() {
        let log = Log::new();
        let (raw, fence) = timeline(&log, "fence", 0);
        FakeFence::answer_reads_with_failure(raw);
        for desc in [wait(&fence, 0), signal(&fence, 1)] {
            let error = desc.check(device(8)).expect_err("the read fails");
            assert_eq!(error.kind(), ErrorKind::Failed);
            assert_eq!(error.operation(), Operation::Submit);
        }
    }

    #[test]
    fn wait_for_maps_a_timeout_to_false_and_keeps_every_other_failure() {
        let log = Log::new();
        let native = FakeDevice::create(&log, "device");
        let (raw, _fence) = timeline(&log, "fence", 3);
        let run = |value: u64, timeout: Duration| {
            // SAFETY: the fake device and fence are live.
            unsafe { wait_for(native, raw, value, timeout) }
        };
        assert!(run(3, Duration::from_micros(2)).expect("the wait succeeds"));
        assert!(!run(4, Duration::ZERO).expect("a timeout is no error"));
        assert!(run(1, Duration::MAX).expect("the wait succeeds"));
        FakeFence::answer_reads_with_failure(raw);
        let error = run(3, Duration::ZERO).expect_err("the wait fails");
        assert_eq!(error.kind(), ErrorKind::Failed);
        assert_eq!(error.operation(), Operation::WaitForFence);
        assert_eq!(
            log.events(),
            [
                Event::wait_for_fences("device", &[("fence", 3)], true, 2000),
                Event::wait_for_fences("device", &[("fence", 4)], true, 0),
                Event::wait_for_fences("device", &[("fence", 1)], true, u64::MAX),
                Event::wait_for_fences("device", &[("fence", 3)], true, 0),
            ]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeDevice::release_raw(native) };
    }

    fn assert_removed<T: std::fmt::Debug>(result: Result<T>, operation: Operation) {
        let error = result.expect_err("the device is removed");
        assert_eq!(error.kind(), ErrorKind::Failed, "{error}");
        assert_eq!(error.operation(), operation, "{error}");
        assert!(
            error
                .to_string()
                .ends_with(": the fence has the value of a removed device"),
            "{error}"
        );
    }

    #[test]
    fn a_removed_direct3d_12_device_gives_an_error_and_no_reached_value() {
        let log = Log::new();
        let native = FakeDevice::create(&log, "device");
        let queue = FakeQueue::create(&log, "queue");
        let (raw, fence) = timeline_on(DeviceType::D3d12, &log, "fence", 0);
        submit(queue, &signal(&fence, 1)).expect("the queue receives it");
        FakeFence::set_value(raw, u64::MAX);
        let before = log.events().len();
        assert_removed(
            fence.current_value(Operation::GetFenceValue),
            Operation::GetFenceValue,
        );
        for desc in [wait(&fence, 1), signal(&fence, 2), signal(&fence, u64::MAX)] {
            assert_removed(submit(queue, &desc), Operation::Submit);
        }
        // SAFETY: the fake device and fence are live, and the fake device
        // waits for any fake fence.
        let waited = unsafe { fence.wait(native, 1, Duration::MAX) };
        assert_removed(waited, Operation::WaitForFence);
        assert_eq!(
            log.events()[before..],
            vec![Event::call("fence", "getCurrentValue"); 5]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeDevice::release_raw(native) };
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeQueue::release_raw(queue) };
    }

    #[test]
    fn a_wait_during_which_a_direct3d_12_device_is_removed_gives_an_error() {
        let log = Log::new();
        let native = FakeDevice::create(&log, "device");
        let (raw, fence) = timeline_on(DeviceType::D3d12, &log, "fence", 0);
        fence.submitted.set(Some(1));
        FakeFence::set_value_in_wait(raw, u64::MAX);
        // SAFETY: the fake device and fence are live, and the fake device
        // waits for any fake fence.
        let waited = unsafe { fence.wait(native, 1, Duration::MAX) };
        assert_removed(waited, Operation::WaitForFence);
        assert_eq!(
            log.events(),
            [
                Event::call("fence", "getCurrentValue"),
                Event::wait_for_fences("device", &[("fence", 1)], true, u64::MAX),
                Event::call("fence", "getCurrentValue"),
            ]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeDevice::release_raw(native) };
    }

    #[test]
    fn a_wait_reports_what_slang_rhi_does_on_each_device_that_stays() {
        for device_type in [DeviceType::D3d12, DeviceType::Vulkan, DeviceType::Cpu] {
            let log = Log::new();
            let native = FakeDevice::create(&log, "device");
            let (raw, fence) = timeline_on(device_type, &log, "fence", 0);
            fence.submitted.set(Some(1));
            // SAFETY: the fake device and fence are live, and the fake device
            // waits for any fake fence.
            let run = || unsafe { fence.wait(native, 1, Duration::ZERO) };
            assert!(!run().expect("a timeout is no error"), "{device_type:?}");
            FakeFence::set_value(raw, 1);
            assert!(run().expect("the wait succeeds"), "{device_type:?}");
            // SAFETY: the test owns the reference of `create` and releases it
            // once.
            unsafe { FakeDevice::release_raw(native) };
        }
    }

    #[test]
    fn the_value_of_a_removed_device_is_refused_on_direct3d_12_only() {
        let reason = "Direct3D 12 keeps the value 18446744073709551615 for the fences of a removed device, so no fence can be given it";
        let error = check_value(DeviceType::D3d12, u64::MAX, Operation::CreateFence)
            .expect_err("the value is that of a removed device");
        assert_eq!(error.kind(), ErrorKind::InvalidArgument);
        assert_eq!(
            error.to_string(),
            format!("cannot create a fence: {reason}")
        );
        check_value(DeviceType::D3d12, u64::MAX - 1, Operation::CreateFence)
            .expect("any other value");
        for device_type in [DeviceType::Vulkan, DeviceType::Cpu] {
            check_value(device_type, u64::MAX, Operation::CreateFence)
                .expect("the value has no meaning");
        }

        let log = Log::new();
        let start = u64::MAX - 2;
        let (_, fence) = timeline_on(DeviceType::D3d12, &log, "fence", start);
        assert_refused(&signal(&fence, u64::MAX), reason);
        signal(&fence, u64::MAX - 1)
            .check(device(8))
            .expect("the largest value");
        for device_type in [DeviceType::Vulkan, DeviceType::Cpu] {
            let (raw, fence) = timeline_on(device_type, &log, "fence", start);
            signal(&fence, u64::MAX)
                .check(device(8))
                .expect("the value has no meaning");
            FakeFence::set_value(raw, u64::MAX);
            assert_eq!(
                fence
                    .current_value(Operation::GetFenceValue)
                    .expect("the fence is read"),
                u64::MAX
            );
        }
    }

    #[test]
    fn a_device_that_is_not_vulkan_takes_values_at_any_distance_and_never_waits_for_the_queue() {
        for device_type in [DeviceType::D3d12, DeviceType::Cpu] {
            let log = Log::new();
            let queue = FakeQueue::create(&log, "queue");
            let (raw, fence) = timeline_on(device_type, &log, "fence", 0);
            submit(queue, &wait(&fence, 0)).expect("the fence has the value");
            let high = u64::MAX - 1;
            submit(queue, &signal(&fence, high)).expect("no limit on the distance");
            submit(queue, &wait(&fence, high)).expect("a submission signals it");
            FakeFence::set_value(raw, high);
            submit(queue, &wait(&fence, 0)).expect("the fence has passed the value");
            assert_eq!(queue_waits(&log), 0, "{device_type:?}");
            assert_refused(
                &signal(&fence, 5),
                "the value 5 to signal is not greater than the current value 18446744073709551614 of the fence",
            );
            // SAFETY: the test owns the reference of `create` and releases it
            // once.
            unsafe { FakeQueue::release_raw(queue) };
        }
    }

    #[test]
    fn a_fence_that_no_submission_used_is_released_at_once() {
        let log = Log::new();
        let queue = FakeQueue::create(&log, "queue");
        let (_, fence) = timeline(&log, "fence", 0);
        assert_refused(
            &signal(&fence, 0),
            "the value 0 to signal is not greater than the current value 0 of the fence",
        );
        retire(fence, queue);
        assert_eq!(
            log.events(),
            [
                Event::call("fence", "getCurrentValue"),
                Event::release("fence", 0),
                Event::freed("fence"),
            ]
        );
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeQueue::release_raw(queue) };
    }

    #[test]
    fn a_fence_that_a_submission_used_is_released_after_a_wait_even_when_its_value_is_reached() {
        let after_wait = [
            Event::call("queue", "waitOnHost"),
            Event::release("fence", 0),
            Event::freed("fence"),
        ];
        let log = Log::new();
        let queue = FakeQueue::create(&log, "queue");
        for reached in [0, 1] {
            let (raw, fence) = timeline(&log, "fence", 0);
            submit(queue, &signal(&fence, 1)).expect("the queue receives it");
            FakeFence::set_value(raw, reached);
            retire(fence, queue);
            assert_eq!(last(&log, 3), after_wait, "at the value {reached}");
        }
        let (_, fence) = timeline(&log, "fence", 0);
        submit(queue, &wait(&fence, 0)).expect("the queue receives it");
        retire(fence, queue);
        assert_eq!(last(&log, 3), after_wait, "waited for");
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeQueue::release_raw(queue) };
    }

    #[test]
    fn a_fence_of_a_failed_submission_is_released_after_a_wait() {
        let log = Log::new();
        let queue = FakeQueue::create(&log, "queue");
        FakeQueue::answer_submits_with_failure(queue);
        for signals in [true, false] {
            let (_, fence) = timeline(&log, "fence", 0);
            let desc = if signals {
                signal(&fence, 1)
            } else {
                wait(&fence, 0)
            };
            submit(queue, &desc).expect_err("the queue refuses it");
            retire(fence, queue);
            assert_eq!(
                last(&log, 3),
                [
                    Event::call("queue", "waitOnHost"),
                    Event::release("fence", 0),
                    Event::freed("fence"),
                ]
            );
        }
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeQueue::release_raw(queue) };
    }

    #[test]
    fn a_used_fence_is_leaked_when_the_wait_fails() {
        let log = Log::new();
        let queue = FakeQueue::create(&log, "queue");
        let (raw, fence) = timeline(&log, "fence", 0);
        submit(queue, &signal(&fence, 1)).expect("the queue receives it");
        FakeQueue::answer_waits_with_failure(queue);
        retire(fence, queue);
        assert_eq!(
            last(&log, 3),
            [
                Event::call("queue", "waitOnHost"),
                Event::add_ref("fence", 2),
                Event::release("fence", 1),
            ]
        );
        // SAFETY: the fence keeps the leaked reference, which nothing else
        // releases, so the test releases it once.
        unsafe { FakeFence::release_raw(raw) };
        // SAFETY: the test owns the reference of `create` and releases it once.
        unsafe { FakeQueue::release_raw(queue) };
    }
}
