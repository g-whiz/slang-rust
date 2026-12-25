//! A shared library that a test loads at run time, so that the test binary
//! has no link requirement for it.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::NonNull;

/// The flag `RTLD_NOW`, with which the loader resolves every symbol at once.
const RTLD_NOW: c_int = 2;

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

/// A loaded library, which stays loaded until the process exits.
pub(super) struct Library(NonNull<c_void>);

impl Library {
    /// Loads the library `name`, or returns `None` when the system has none.
    pub(super) fn open(name: &CStr) -> Option<Self> {
        // SAFETY: `name` is a live NUL-terminated string, and the tests load
        // only libraries of drivers, whose initializers any program may run.
        NonNull::new(unsafe { dlopen(name.as_ptr(), RTLD_NOW) }).map(Self)
    }

    /// Returns the function `name` of the library, and fails the test when
    /// the library has none.
    ///
    /// # Safety
    ///
    /// `F` is an `unsafe extern "C"` function pointer type with the signature
    /// of the function `name`. Breaking this is undefined behaviour.
    pub(super) unsafe fn function<F: Copy>(&self, name: &CStr) -> F {
        assert_eq!(size_of::<F>(), size_of::<*mut c_void>());
        // SAFETY: the handle is that of a loaded library, and `name` is a live
        // NUL-terminated string.
        let address = unsafe { dlsym(self.0.as_ptr(), name.as_ptr()) };
        assert!(!address.is_null(), "the library has no {name:?}");
        // SAFETY: `address` is the non-null address of the function `name`,
        // the sizes agree by the check above, and the caller guarantees that
        // `F` is the type of a pointer to that function.
        unsafe { std::mem::transmute_copy::<*mut c_void, F>(&address) }
    }
}

/// Returns the pointer that the value `value` of a native handle stands for.
pub(super) fn pointer(value: u64) -> *mut c_void {
    std::ptr::with_exposed_provenance_mut(usize::try_from(value).expect("the value is an address"))
}
