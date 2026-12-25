use std::any::Any;
use std::fmt;
use std::mem::ManuallyDrop;
use std::ptr::{self, NonNull};
use std::rc::Rc;

use slang_rhi_sys::{IDevice, ISurface, ITexture};

use crate::command::CommandQueue;
use crate::error::{self, Error, Operation, Result};
use crate::guard;
use crate::owned::Owned;
use crate::surface::PresentStatus;

/// The queue of the device of a surface, as the surface uses it.
pub(super) trait Queue {
    /// Waits until the queue has run every command buffer that it received.
    fn wait(&self) -> Result<()>;

    /// Submits no command buffer, which consumes the semaphores and the fence
    /// of an acquired image when the queue still holds them.
    fn submit_nothing(&self) -> Result<()>;
}

impl Queue for CommandQueue {
    fn wait(&self) -> Result<()> {
        self.wait_on_host()
    }

    fn submit_nothing(&self) -> Result<()> {
        self.submit([])
    }
}

/// The native surface of a window, with everything that has to outlive it.
///
/// slang-rhi stores the semaphores and the fence of an acquired image in the
/// queue, where the next submission of any kind consumes them, and destroys
/// them with the swapchain. The invariant of this type is that no method
/// returns or unwinds between the acquisition of an image and its
/// presentation, and that the queue has finished every command buffer that
/// names an image of the swapchain before slang-rhi destroys the swapchain.
///
/// The destructor releases the native surface before the fields drop, so the
/// window outlives it, and an abandoned surface is never released.
pub(super) struct NativeSurface {
    raw: ManuallyDrop<Owned<ISurface>>,
    window: Rc<dyn Any>,
    queue: Rc<dyn Queue>,
    abandoned: bool,
}

impl NativeSurface {
    /// Creates the native surface of the window that `handle` names.
    ///
    /// `queue` is the queue of the device, and keeps it alive.
    ///
    /// # Safety
    ///
    /// `device` points to a live device, which `queue` keeps alive. Every
    /// pointer in `handle`, to a display or to a surface of Wayland, points to
    /// a live object of its type as long as `window` lives. An identifier in
    /// `handle`, of a window of Xlib or Win32, need not name a live window,
    /// because the window system reports one that does not as an error.
    /// Breaking any of these is undefined behaviour.
    pub(super) unsafe fn create(
        device: NonNull<IDevice>,
        handle: slang_rhi_sys::WindowHandle,
        window: Rc<dyn Any>,
        queue: Rc<dyn Queue>,
    ) -> Result<Self> {
        let device = device.as_ptr();
        let mut out: *mut ISurface = ptr::null_mut();
        let result = guard::call("IDevice::createSurface", || {
            // SAFETY: the caller guarantees that `device` is live and that the
            // pointers in `handle` are valid, `handle` is a live record, and
            // `out` is a live out-pointer.
            unsafe { IDevice::createSurface(device, &raw const handle, &raw mut out) }
        });
        error::check(Operation::CreateSurface, result, None)?;
        // SAFETY: the call succeeded, and slang-rhi returns the surface with
        // one reference added for the caller.
        let raw =
            unsafe { Owned::adopt(out) }.ok_or_else(|| Error::null(Operation::CreateSurface))?;
        Ok(Self::new(raw, window, queue))
    }

    fn new(raw: Owned<ISurface>, window: Rc<dyn Any>, queue: Rc<dyn Queue>) -> Self {
        Self {
            raw: ManuallyDrop::new(raw),
            window,
            queue,
            abandoned: false,
        }
    }

    /// Returns the preferred format of the surface and every format that it
    /// supports, in the order in which slang-rhi lists them.
    pub(super) fn formats(&self) -> Result<(slang_rhi_sys::Format, Vec<slang_rhi_sys::Format>)> {
        let surface = self.raw.as_ptr();
        let info = guard::call("ISurface::getInfo", || {
            // SAFETY: `surface` is live while `self` lives.
            unsafe { ISurface::getInfo(surface) }
        });
        // SAFETY: slang-rhi returns null or a pointer to a record that the
        // surface holds, which nothing changes after the creation, and the
        // reference does not outlive this method.
        let info = unsafe { info.as_ref() }.ok_or_else(|| Error::null(Operation::CreateSurface))?;
        let count = usize::try_from(info.formatCount).unwrap_or(0);
        if count == 0 || info.formats.is_null() {
            return Ok((info.preferredFormat, Vec::new()));
        }
        // SAFETY: `formats` is not null and points to `formatCount` formats
        // that live as long as the surface, and the slice does not outlive
        // this method.
        let formats = unsafe { std::slice::from_raw_parts(info.formats, count) };
        Ok((info.preferredFormat, formats.to_vec()))
    }

    /// Replaces the swapchain by one of the configuration `config`, after a
    /// wait for the queue, and returns the size of its images.
    pub(super) fn configure(&mut self, config: &slang_rhi_sys::SurfaceConfig) -> Result<[u32; 2]> {
        if self.abandoned {
            return Err(Error::failed(
                Operation::ConfigureSurface,
                "an earlier presentation failed and left the surface unusable, so the program has to create the surface again, and may need a new window, which the old swapchain still holds",
            ));
        }
        self.queue.wait()?;
        let surface = self.raw.as_ptr();
        let config: *const slang_rhi_sys::SurfaceConfig = config;
        let result = guard::call("ISurface::configure", || {
            // SAFETY: `surface` is live while `self` lives, `config` is a
            // live record, no image is acquired, and the queue has finished
            // every command buffer that names an image of the old swapchain.
            unsafe { ISurface::configure(surface, config) }
        });
        error::check(Operation::ConfigureSurface, result, None)?;
        let actual = guard::call("ISurface::getConfig", || {
            // SAFETY: `surface` is live while `self` lives.
            unsafe { ISurface::getConfig(surface) }
        });
        // SAFETY: slang-rhi returns null or a pointer to the configuration
        // that the surface holds, which nothing changes before this method
        // returns, and the reference does not outlive it.
        let actual =
            unsafe { actual.as_ref() }.ok_or_else(|| Error::null(Operation::ConfigureSurface))?;
        Ok([actual.width, actual.height])
    }

    /// Acquires an image, runs `draw` with it, which draws into the image and
    /// submits the work as the only submission of the queue, and presents
    /// the image.
    ///
    /// The image is presented as well when `draw` fails or panics, so that
    /// the queue keeps no semaphore of the swapchain.
    pub(super) fn present(
        &mut self,
        draw: impl FnOnce(Owned<ITexture>) -> Result<()>,
    ) -> Result<PresentStatus> {
        let surface = self.raw.as_ptr();
        let mut out: *mut ITexture = ptr::null_mut();
        let result = guard::call("ISurface::acquireNextImage", || {
            // SAFETY: `surface` is live while `self` lives, and `out` is a
            // live out-pointer.
            unsafe { ISurface::acquireNextImage(surface, &raw mut out) }
        });
        if error::check(Operation::Present, result, None).is_err() {
            return Ok(PresentStatus::Outdated);
        }
        let acquired = Acquired { surface: self };
        // SAFETY: the call succeeded, and slang-rhi returns the image with
        // one reference added for the caller.
        let image = unsafe { Owned::adopt(out) }.ok_or_else(|| Error::null(Operation::Present))?;
        draw(image)?;
        acquired.present()?;
        Ok(PresentStatus::Presented)
    }

    fn present_image(&self) -> Result<()> {
        let surface = self.raw.as_ptr();
        let result = guard::call("ISurface::present", || {
            // SAFETY: `surface` is live while `self` lives.
            unsafe { ISurface::present(surface) }
        });
        error::check(Operation::Present, result, None)
    }

    /// Keeps the native surface, its window, and its device alive until the
    /// process ends, because the queue may still name semaphores of the
    /// swapchain or run commands that use its images. This makes no call into
    /// slang-rhi.
    fn abandon(&mut self) {
        self.abandoned = true;
        let _kept = ManuallyDrop::new((Rc::clone(&self.window), Rc::clone(&self.queue)));
    }
}

impl Drop for NativeSurface {
    fn drop(&mut self) {
        if !self.abandoned && (guard::in_call() || self.queue.wait().is_err()) {
            self.abandon();
        }
        if !self.abandoned {
            // SAFETY: only this destructor drops the reference, and nothing
            // uses it afterwards.
            unsafe { ManuallyDrop::drop(&mut self.raw) };
        }
    }
}

impl fmt::Debug for NativeSurface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeSurface")
            .field("raw", &self.raw)
            .finish_non_exhaustive()
    }
}

/// An acquired image that nothing has presented yet.
///
/// Its destructor presents the image. slang-rhi then submits an empty command
/// buffer first when the queue still holds the semaphores of the image. When
/// the presentation fails, the destructor submits nothing once more itself, so
/// that the queue holds no semaphore whichever step failed, and it abandons
/// the surface only when that fails as well.
struct Acquired<'s> {
    surface: &'s mut NativeSurface,
}

impl Acquired<'_> {
    fn present(self) -> Result<()> {
        ManuallyDrop::new(self).surface.present_image()
    }
}

impl Drop for Acquired<'_> {
    fn drop(&mut self) {
        if self.surface.present_image().is_err() && self.surface.queue.submit_nothing().is_err() {
            self.surface.abandon();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::ffi::c_void;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::ptr::{self, NonNull};
    use std::rc::{Rc, Weak};

    use slang_compiler_sys::{ISlangUnknown, ISlangUnknownVtbl, SlangResult, SlangUUID};
    use slang_rhi_sys::{
        Format, IResource, IResourceVtbl, ISurface, ISurfaceVtbl, ITexture, ITextureView,
        ITextureVtbl, NativeHandle, SubresourceLayout, SurfaceConfig, SurfaceInfo, TextureDesc,
        TextureUsage, TextureViewDesc,
    };

    use super::{NativeSurface, Queue};
    use crate::ErrorKind;
    use crate::error::{Error, Operation, Result};
    use crate::guard;
    use crate::owned::Owned;
    use crate::surface::PresentStatus;

    type Log = Rc<RefCell<Vec<&'static str>>>;

    static FORMATS: [Format; 2] = [Format::BGRA8Unorm, Format::BGRA8UnormSrgb];

    /// A fake `ISurface` or `ITexture`, which records its calls and frees
    /// itself with its last reference.
    #[repr(C)]
    struct Fake {
        vtable: *const c_void,
        count: Cell<u32>,
        freed: &'static str,
        log: Log,
        info: SurfaceInfo,
        config: Cell<SurfaceConfig>,
        image: Cell<*mut ITexture>,
        acquire: Cell<SlangResult>,
        configure: Cell<SlangResult>,
        present: Cell<SlangResult>,
    }

    impl Fake {
        fn create<V>(vtable: &'static V, freed: &'static str, log: &Log) -> NonNull<Self> {
            NonNull::from(Box::leak(Box::new(Self {
                vtable: ptr::from_ref(vtable).cast(),
                count: Cell::new(1),
                freed,
                log: Rc::clone(log),
                info: SurfaceInfo {
                    preferredFormat: Format::BGRA8UnormSrgb,
                    supportedUsage: TextureUsage::Present,
                    formats: FORMATS.as_ptr(),
                    formatCount: 2,
                },
                config: Cell::new(SurfaceConfig::default()),
                image: Cell::new(ptr::null_mut()),
                acquire: Cell::new(SlangResult::SLANG_OK),
                configure: Cell::new(SlangResult::SLANG_OK),
                present: Cell::new(SlangResult::SLANG_OK),
            })))
        }

        /// Returns the fake behind an interface pointer.
        ///
        /// # Safety
        ///
        /// `this` comes from [`Fake::create`], and the fake is not freed while
        /// the reference lives. Breaking either is undefined behaviour.
        unsafe fn of<'a, I>(this: *mut I) -> &'a Self {
            // SAFETY: the caller guarantees that `this` points to a live
            // `Fake`, which is only read through shared references and cells.
            unsafe { &*this.cast::<Self>() }
        }

        fn push(&self, event: &'static str) {
            self.log.borrow_mut().push(event);
        }
    }

    unsafe extern "system-unwind" fn query_interface(
        _: *mut ISlangUnknown,
        _: *const SlangUUID,
        _: *mut *mut c_void,
    ) -> SlangResult {
        SlangResult::SLANG_E_NO_INTERFACE
    }

    unsafe extern "system-unwind" fn add_ref(this: *mut ISlangUnknown) -> u32 {
        // SAFETY: the vtables of this module belong to live fakes only.
        let fake = unsafe { Fake::of(this) };
        fake.count.set(fake.count.get() + 1);
        fake.count.get()
    }

    unsafe extern "system-unwind" fn release(this: *mut ISlangUnknown) -> u32 {
        // SAFETY: as in `add_ref`.
        let fake = unsafe { Fake::of(this) };
        let count = fake.count.get() - 1;
        fake.count.set(count);
        if count == 0 {
            fake.push(fake.freed);
            // SAFETY: the count reached zero, so no reference remains, and
            // `create` allocated the fake as a `Box`. The shared reference
            // `fake` is not used after this point.
            let fake = unsafe { Box::from_raw(this.cast::<Fake>()) };
            if let Some(image) = NonNull::new(fake.image.get()) {
                // SAFETY: the fake owned one reference to its live image,
                // which this releases.
                unsafe { ITexture::release(image.as_ptr()) };
            }
        }
        count
    }

    const UNKNOWN: ISlangUnknownVtbl = ISlangUnknownVtbl {
        queryInterface: query_interface,
        addRef: add_ref,
        release,
    };

    unsafe extern "system-unwind" fn get_info(this: *mut ISurface) -> *const SurfaceInfo {
        // SAFETY: as in `add_ref`.
        &raw const unsafe { Fake::of(this) }.info
    }

    unsafe extern "system-unwind" fn get_config(this: *mut ISurface) -> *const SurfaceConfig {
        // SAFETY: as in `add_ref`.
        unsafe { Fake::of(this) }.config.as_ptr()
    }

    unsafe extern "system-unwind" fn configure(
        this: *mut ISurface,
        config: *const SurfaceConfig,
    ) -> SlangResult {
        // SAFETY: as in `add_ref`.
        let fake = unsafe { Fake::of(this) };
        // SAFETY: the crate passes a live record.
        let config = unsafe { config.read() };
        fake.push("configure");
        fake.config.set(SurfaceConfig {
            width: config.width.min(100),
            ..config
        });
        fake.configure.get()
    }

    unsafe extern "system-unwind" fn unconfigure(_: *mut ISurface) -> SlangResult {
        SlangResult::SLANG_E_NOT_IMPLEMENTED
    }

    unsafe extern "system-unwind" fn acquire(
        this: *mut ISurface,
        out: *mut *mut ITexture,
    ) -> SlangResult {
        // SAFETY: as in `add_ref`.
        let fake = unsafe { Fake::of(this) };
        fake.push("acquire");
        // SAFETY: the crate passes a live out-pointer.
        unsafe { out.write(fake.image.replace(ptr::null_mut())) };
        fake.acquire.get()
    }

    unsafe extern "system-unwind" fn present(this: *mut ISurface) -> SlangResult {
        // SAFETY: as in `add_ref`.
        let fake = unsafe { Fake::of(this) };
        fake.push("present");
        fake.present.get()
    }

    static SURFACE: ISurfaceVtbl = ISurfaceVtbl {
        base: UNKNOWN,
        getInfo: get_info,
        getConfig: get_config,
        configure,
        unconfigure,
        acquireNextImage: acquire,
        present,
    };

    unsafe extern "system-unwind" fn resource_handle(
        _: *mut IResource,
        _: *mut NativeHandle,
    ) -> SlangResult {
        SlangResult::SLANG_E_NOT_IMPLEMENTED
    }

    unsafe extern "system-unwind" fn texture_desc(_: *mut ITexture) -> *const TextureDesc {
        ptr::null()
    }

    unsafe extern "system-unwind" fn shared_handle(
        _: *mut ITexture,
        _: *mut NativeHandle,
    ) -> SlangResult {
        SlangResult::SLANG_E_NOT_IMPLEMENTED
    }

    unsafe extern "system-unwind" fn create_view(
        _: *mut ITexture,
        _: *const TextureViewDesc,
        _: *mut *mut ITextureView,
    ) -> SlangResult {
        SlangResult::SLANG_E_NOT_IMPLEMENTED
    }

    unsafe extern "system-unwind" fn default_view(
        _: *mut ITexture,
        _: *mut *mut ITextureView,
    ) -> SlangResult {
        SlangResult::SLANG_E_NOT_IMPLEMENTED
    }

    unsafe extern "system-unwind" fn layout(
        _: *mut ITexture,
        _: u32,
        _: usize,
        _: *mut SubresourceLayout,
    ) -> SlangResult {
        SlangResult::SLANG_E_NOT_IMPLEMENTED
    }

    static TEXTURE: ITextureVtbl = ITextureVtbl {
        base: IResourceVtbl {
            base: UNKNOWN,
            getNativeHandle: resource_handle,
        },
        getDesc: texture_desc,
        getSharedHandle: shared_handle,
        createView: create_view,
        getDefaultView: default_view,
        getSubresourceLayout: layout,
    };

    /// A window value that records its drop.
    struct Window(Log);

    impl Drop for Window {
        fn drop(&mut self) {
            self.0.borrow_mut().push("window dropped");
        }
    }

    /// A queue that records its calls.
    struct FakeQueue {
        log: Log,
        refuses: bool,
        fails_to_wait: bool,
    }

    impl Queue for FakeQueue {
        fn wait(&self) -> Result<()> {
            self.log.borrow_mut().push("wait");
            if self.fails_to_wait {
                Err(Error::null(Operation::WaitOnHost))
            } else {
                Ok(())
            }
        }

        fn submit_nothing(&self) -> Result<()> {
            self.log.borrow_mut().push("submit nothing");
            if self.refuses {
                Err(Error::null(Operation::Submit))
            } else {
                Ok(())
            }
        }
    }

    /// Releases a reference to `leaked` that an abandoned surface leaked, which
    /// is the only one left.
    fn reclaim<T: ?Sized>(leaked: &Weak<T>) {
        let owner = leaked.upgrade().expect("the surface leaked a reference");
        assert_eq!(Rc::strong_count(&owner), 2);
        // SAFETY: the pointer comes from an `Rc`, and the count of 2 holds the
        // leaked reference, which nothing else releases.
        unsafe { Rc::decrement_strong_count(Rc::as_ptr(&owner)) };
    }

    /// Returns a surface over a new fake with one image, the fake, and the
    /// log of both.
    fn surface() -> (NativeSurface, NonNull<Fake>, Log) {
        surface_on(false, false)
    }

    /// Returns what [`surface`] does, on a queue that refuses an empty
    /// submission when `refuses` is true, and whose wait fails when
    /// `fails_to_wait` is true.
    fn surface_on(refuses: bool, fails_to_wait: bool) -> (NativeSurface, NonNull<Fake>, Log) {
        let log = Log::default();
        let fake = Fake::create(&SURFACE, "surface freed", &log);
        let image = Fake::create(&TEXTURE, "image freed", &log);
        // SAFETY: the fake is live, because the caller keeps the surface.
        unsafe { fake.as_ref() }.image.set(image.as_ptr().cast());
        // SAFETY: the new fake carries one reference, which `adopt` takes.
        let raw = unsafe { Owned::adopt(fake.as_ptr().cast::<ISurface>()) }.expect("not null");
        let native = NativeSurface::new(
            raw,
            Rc::new(Window(Rc::clone(&log))),
            Rc::new(FakeQueue {
                log: Rc::clone(&log),
                refuses,
                fails_to_wait,
            }),
        );
        (native, fake, log)
    }

    /// Makes the fake answer every presentation with `result`.
    fn answer_presents(fake: NonNull<Fake>, result: SlangResult) {
        // SAFETY: the callers hold the surface of the fake.
        unsafe { fake.as_ref() }.present.set(result);
    }

    /// Releases the reference to the fake that an abandoned surface leaked.
    fn release_leaked(fake: NonNull<Fake>) {
        // SAFETY: the fake is live, because the leaked reference is the one
        // that this releases.
        unsafe { ISurface::release(fake.as_ptr().cast()) };
    }

    #[test]
    fn formats_copies_the_list_of_the_surface() {
        let (native, _, _) = surface();
        assert_eq!(
            native.formats().expect("the formats"),
            (Format::BGRA8UnormSrgb, FORMATS.to_vec())
        );
    }

    #[test]
    fn dropping_a_surface_waits_then_frees_it_and_then_drops_the_window() {
        let (native, _, log) = surface();
        drop(native);
        assert_eq!(
            *log.borrow(),
            ["wait", "surface freed", "image freed", "window dropped"]
        );
    }

    #[test]
    fn configure_waits_first_and_returns_the_size_that_the_surface_chose() {
        let (mut native, fake, log) = surface();
        let config = SurfaceConfig {
            width: 640,
            height: 480,
            ..SurfaceConfig::default()
        };
        assert_eq!(native.configure(&config).expect("configured"), [100, 480]);
        assert_eq!(*log.borrow(), ["wait", "configure"]);
        // SAFETY: the surface keeps the fake alive.
        unsafe { fake.as_ref() }
            .configure
            .set(SlangResult::SLANG_FAIL);
        let error = native.configure(&config).expect_err("slang-rhi fails");
        assert_eq!(error.kind(), ErrorKind::Failed);
        assert_eq!(error.operation(), Operation::ConfigureSurface);
    }

    #[test]
    fn present_draws_between_the_acquisition_and_the_presentation() {
        let (mut native, _, log) = surface();
        let drawn = Rc::clone(&log);
        let status = native
            .present(|image| {
                drawn.borrow_mut().push("draw");
                drop(image);
                Ok(())
            })
            .expect("presented");
        assert_eq!(status, PresentStatus::Presented);
        assert_eq!(*log.borrow(), ["acquire", "draw", "image freed", "present"]);
    }

    #[test]
    fn a_failed_acquisition_is_outdated_and_neither_draws_nor_presents() {
        let (mut native, fake, log) = surface();
        // SAFETY: the surface keeps the fake alive.
        let state = unsafe { fake.as_ref() };
        state.acquire.set(SlangResult::SLANG_FAIL);
        // SAFETY: the image is live, and the fake gives up its one reference.
        unsafe { ITexture::release(state.image.replace(ptr::null_mut())) };
        log.borrow_mut().clear();
        let status = native
            .present(|_image| Err(Error::null(Operation::Draw)))
            .expect("outdated is no error");
        assert_eq!(status, PresentStatus::Outdated);
        assert_eq!(*log.borrow(), ["acquire"]);
    }

    #[test]
    fn a_draw_that_fails_or_panics_still_presents_the_image() {
        let (mut native, _, log) = surface();
        let error = native
            .present(|_image| Err(Error::null(Operation::Draw)))
            .expect_err("the draw fails");
        assert_eq!(error.operation(), Operation::Draw);
        assert_eq!(*log.borrow(), ["acquire", "image freed", "present"]);

        let (mut native, _, log) = surface();
        catch_unwind(AssertUnwindSafe(|| {
            native.present(|_image| -> Result<()> { panic!("the draw panics") })
        }))
        .expect_err("the panic continues");
        assert_eq!(*log.borrow(), ["acquire", "image freed", "present"]);
        native
            .configure(&SurfaceConfig::default())
            .expect("the surface stays usable");
    }

    #[test]
    fn an_acquisition_without_an_image_fails_and_still_presents() {
        let (mut native, fake, log) = surface();
        // SAFETY: the surface keeps the fake alive.
        let image = unsafe { fake.as_ref() }.image.replace(ptr::null_mut());
        // SAFETY: the fake no longer holds the image, whose one reference
        // this releases.
        unsafe { ITexture::release(image) };
        log.borrow_mut().clear();
        let error = native.present(|_image| Ok(())).expect_err("no image");
        assert_eq!(error.kind(), ErrorKind::Failed);
        assert_eq!(error.operation(), Operation::Present);
        assert_eq!(*log.borrow(), ["acquire", "present"]);
    }

    #[test]
    fn a_failed_presentation_after_the_draw_leaves_the_surface_configurable() {
        let (mut native, fake, _) = surface();
        answer_presents(fake, SlangResult::SLANG_FAIL);
        let error = native.present(|_image| Ok(())).expect_err("it fails");
        assert_eq!(error.kind(), ErrorKind::Failed);
        assert_eq!(error.operation(), Operation::Present);
        native
            .configure(&SurfaceConfig::default())
            .expect("the surface stays usable");
    }

    #[test]
    fn an_empty_submission_frees_the_queue_of_an_image_that_cannot_be_presented() {
        let (mut native, fake, log) = surface();
        answer_presents(fake, SlangResult::SLANG_FAIL);
        native
            .present(|_image| Err(Error::null(Operation::Submit)))
            .expect_err("the draw fails");
        native
            .configure(&SurfaceConfig::default())
            .expect("the surface stays usable");
        drop(native);
        assert_eq!(
            *log.borrow(),
            [
                "acquire",
                "image freed",
                "present",
                "submit nothing",
                "wait",
                "configure",
                "wait",
                "surface freed",
                "window dropped",
            ]
        );
    }

    #[test]
    fn a_surface_whose_image_stays_in_the_queue_is_never_configured_nor_freed() {
        let (mut native, fake, log) = surface_on(true, false);
        let window = Rc::downgrade(&native.window);
        let queue = Rc::downgrade(&native.queue);
        answer_presents(fake, SlangResult::SLANG_FAIL);
        native
            .present(|_image| Err(Error::null(Operation::Submit)))
            .expect_err("the draw fails");
        let error = native
            .configure(&SurfaceConfig::default())
            .expect_err("the surface is unusable");
        assert_eq!(error.kind(), ErrorKind::Failed);
        drop(native);
        assert_eq!(
            *log.borrow(),
            ["acquire", "image freed", "present", "submit nothing"]
        );
        release_leaked(fake);
        reclaim(&window);
        reclaim(&queue);
        assert_eq!(
            log.borrow().iter().skip(4).collect::<Vec<_>>(),
            [&"surface freed", &"window dropped"]
        );
    }

    #[test]
    fn a_surface_whose_queue_fails_to_wait_is_dropped_without_freeing_it() {
        let (native, fake, log) = surface_on(false, true);
        let window = Rc::downgrade(&native.window);
        let queue = Rc::downgrade(&native.queue);
        drop(native);
        assert_eq!(*log.borrow(), ["wait"]);
        release_leaked(fake);
        reclaim(&window);
        reclaim(&queue);
        assert_eq!(
            *log.borrow(),
            ["wait", "surface freed", "image freed", "window dropped"]
        );
    }

    #[test]
    fn a_surface_that_is_dropped_inside_a_call_makes_no_other_call() {
        let (native, fake, log) = surface();
        let window = Rc::downgrade(&native.window);
        let queue = Rc::downgrade(&native.queue);
        guard::call("Test::outer", || drop(native));
        assert_eq!(*log.borrow(), Vec::<&str>::new());
        release_leaked(fake);
        reclaim(&window);
        reclaim(&queue);
        assert_eq!(
            *log.borrow(),
            ["surface freed", "image freed", "window dropped"]
        );
    }
}
