use std::fmt;
use std::ptr::NonNull;

use slang_compiler_sys::ISlangBlob;
use slang_rhi_sys::{
    IAccelerationStructure, IBuffer, ICommandBuffer, ICommandEncoder, ICommandQueue,
    IComputePipeline, IDevice, IFence, IInputLayout, IMicromap, IQueryPool, IRayTracingPipeline,
    IRenderPipeline, ISampler, IShaderObject, IShaderProgram, IShaderTable, ITexture, ITextureView,
};

use crate::guard;

/// The counting methods of a generated interface type of slang-rhi or Slang.
///
/// # Safety
///
/// An implementer guarantees that `Self` is a generated interface type of
/// slang-rhi or Slang that derives from `ISlangUnknown`, and that each function
/// calls the method of the same name through the vtable of the object that `this`
/// points to. Breaking either condition is undefined behaviour, because
/// [`Owned`] then counts through the wrong vtable entry.
pub(crate) unsafe trait RhiInterface {
    /// Calls `addRef` on the object.
    ///
    /// # Safety
    ///
    /// `this` points to a live object that implements `Self`. Breaking it is
    /// undefined behaviour.
    unsafe fn add_ref(this: *mut Self) -> u32;

    /// Calls `release` on the object.
    ///
    /// # Safety
    ///
    /// `this` points to a live object that implements `Self`, and the caller
    /// owns the reference that the call releases. Breaking either is
    /// undefined behaviour.
    unsafe fn release(this: *mut Self) -> u32;
}

macro_rules! rhi_interfaces {
    ($($interface:ident),+ $(,)?) => {$(
        // SAFETY: `$interface` is a generated interface type of slang-rhi
        // or Slang that derives from `ISlangUnknown`, and its generated thunks
        // call the counting methods through the object's own vtable.
        unsafe impl RhiInterface for $interface {
            unsafe fn add_ref(this: *mut Self) -> u32 {
                guard::call(concat!(stringify!($interface), "::addRef"), || {
                    // SAFETY: the caller guarantees that `this` points to a
                    // live object that implements the interface.
                    unsafe { $interface::addRef(this) }
                })
            }

            unsafe fn release(this: *mut Self) -> u32 {
                guard::call(concat!(stringify!($interface), "::release"), || {
                    // SAFETY: the caller guarantees that `this` points to a
                    // live object that implements the interface and owns the
                    // reference that this call releases.
                    unsafe { $interface::release(this) }
                })
            }
        }
    )+};
}

rhi_interfaces!(
    IDevice,
    IShaderProgram,
    IComputePipeline,
    IBuffer,
    ICommandQueue,
    ICommandEncoder,
    ICommandBuffer,
    IShaderObject,
    ITexture,
    ITextureView,
    ISampler,
    IInputLayout,
    IRenderPipeline,
    IAccelerationStructure,
    IMicromap,
    IQueryPool,
    IRayTracingPipeline,
    IShaderTable,
    IFence,
    ISlangBlob,
);

/// An owning interface pointer, which holds exactly one reference to an
/// object of slang-rhi or a blob of Slang.
///
/// It is the only code of the crate that adds or releases a reference. Its
/// invariant is that `raw` points to a live object that implements `T`, and
/// that the value owns one reference to it.
pub(crate) struct Owned<T: RhiInterface> {
    raw: NonNull<T>,
}

impl<T: RhiInterface> Owned<T> {
    /// Adopts the reference of an output pointer that a call of slang-rhi or
    /// Slang wrote, or returns `None` for a null pointer.
    ///
    /// # Safety
    ///
    /// `raw` is null, or it points to a live object that implements `T`, the
    /// call that wrote it added one reference for the caller, and the caller
    /// transfers that reference to the returned value. Breaking any of them is
    /// undefined behaviour.
    pub(crate) unsafe fn adopt(raw: *mut T) -> Option<Self> {
        NonNull::new(raw).map(|raw| Self { raw })
    }

    /// Returns the pointer without changing the count.
    pub(crate) fn as_ptr(&self) -> *mut T {
        self.raw.as_ptr()
    }

    /// Returns the pointer without changing the count.
    pub(crate) fn as_non_null(&self) -> NonNull<T> {
        self.raw
    }
}

impl<T: RhiInterface> Clone for Owned<T> {
    fn clone(&self) -> Self {
        // SAFETY: `self.raw` points to a live object that implements `T`,
        // because `self` owns a reference to it, and the returned value owns
        // the reference that this adds.
        unsafe { T::add_ref(self.raw.as_ptr()) };
        Self { raw: self.raw }
    }
}

impl<T: RhiInterface> Drop for Owned<T> {
    fn drop(&mut self) {
        // SAFETY: `self` owns one reference to a live object that implements
        // `T`, and `drop` runs once, so the reference is released once.
        unsafe { T::release(self.raw.as_ptr()) };
    }
}

impl<T: RhiInterface> fmt::Debug for Owned<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Owned").field(&self.raw).finish()
    }
}

#[cfg(test)]
mod tests {
    use std::ptr::NonNull;

    use slang_rhi_sys::{
        IAccelerationStructure, IBuffer, ICommandQueue, IRenderPipeline, IShaderObject,
    };

    use super::{Owned, RhiInterface};
    use crate::fake::{
        Event, FakeAccelerationStructure, FakeBuffer, FakeQueue, FakeRenderPipeline,
        FakeShaderObject, Log,
    };

    #[test]
    fn adopt_of_null_is_none_and_counts_nothing() {
        // SAFETY: a null pointer meets the condition of `adopt`.
        assert!(unsafe { Owned::<IBuffer>::adopt(std::ptr::null_mut()) }.is_none());
    }

    #[test]
    fn adopt_then_drop_releases_the_one_reference_and_frees_the_object() {
        let log = Log::new();
        let buffer = FakeBuffer::create(&log, "buffer");
        // SAFETY: the new fake buffer carries one reference, which `adopt`
        // takes.
        let owned = unsafe { Owned::<IBuffer>::adopt(buffer.as_ptr()) }.expect("non-null");
        drop(owned);
        assert_eq!(
            log.events(),
            [Event::release("buffer", 0), Event::freed("buffer")]
        );
    }

    #[test]
    fn clone_adds_a_reference_and_each_drop_releases_one() {
        let log = Log::new();
        let raw = FakeShaderObject::create(&log, "object");
        // SAFETY: the new fake object carries one reference, which `adopt`
        // takes.
        let first = unsafe { Owned::<IShaderObject>::adopt(raw.as_ptr()) }.expect("non-null");
        let second = first.clone();
        assert_eq!(first.as_ptr(), second.as_ptr());
        drop(first);
        drop(second);
        assert_eq!(
            log.events(),
            [
                Event::add_ref("object", 2),
                Event::release("object", 1),
                Event::release("object", 0),
                Event::freed("object"),
            ]
        );
    }

    /// Adopts the one reference of `raw`, clones the owning pointer, drops
    /// the original first, and checks through `log` that the object lives
    /// until the clone is dropped.
    fn check_clone_outlives_the_original<T: RhiInterface>(
        log: &Log,
        name: &'static str,
        raw: NonNull<T>,
    ) {
        // SAFETY: the new fake object carries one reference, which `adopt`
        // takes.
        let original = unsafe { Owned::<T>::adopt(raw.as_ptr()) }.expect("non-null");
        let clone = original.clone();
        drop(original);
        assert_eq!(
            log.events(),
            [Event::add_ref(name, 2), Event::release(name, 1)],
            "{name}"
        );
        drop(clone);
        assert_eq!(
            log.events(),
            [
                Event::add_ref(name, 2),
                Event::release(name, 1),
                Event::release(name, 0),
                Event::freed(name),
            ],
            "{name}"
        );
    }

    #[test]
    fn a_clone_of_a_buffer_queue_render_pipeline_or_acceleration_structure_keeps_the_object_after_the_original()
     {
        let log = Log::new();
        check_clone_outlives_the_original::<IBuffer>(
            &log,
            "buffer",
            FakeBuffer::create(&log, "buffer"),
        );
        let log = Log::new();
        check_clone_outlives_the_original::<ICommandQueue>(
            &log,
            "queue",
            FakeQueue::create(&log, "queue"),
        );
        let log = Log::new();
        check_clone_outlives_the_original::<IRenderPipeline>(
            &log,
            "pipeline",
            FakeRenderPipeline::create(&log, "pipeline"),
        );
        let log = Log::new();
        check_clone_outlives_the_original::<IAccelerationStructure>(
            &log,
            "structure",
            FakeAccelerationStructure::create(&log, "structure"),
        );
    }
}
