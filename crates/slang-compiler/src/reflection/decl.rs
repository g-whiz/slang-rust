use std::fmt;
use std::hash::{Hash, Hasher};
use std::ptr::NonNull;

use slang_compiler_sys::{
    SlangReflectionDecl, spReflectionDecl_getKind, spReflectionDecl_getName,
    spReflectionDecl_getParent,
};

use super::DeclKind;
use crate::error::{Operation, Result};
use crate::guard;
use crate::session::Session;
use crate::strings::borrowed_str;

/// A declaration of Slang code, such as a function, a structure, or a whole
/// module, with the declaration that it sits in.
///
/// Get the declaration of a function from
/// [`Function::decl`](super::Function::decl) and that of a module from
/// [`Module::decl`](crate::Module::decl). Slang calls it `DeclReflection`.
/// It borrows the object that it came from, so it cannot outlive it.
///
/// Two handles are equal exactly when they stand for the same declaration
/// of the source, whatever object each came from. The name of a declaration
/// does not identify it, because a file can start with a `module`
/// declaration of a name other than the one it was loaded under.
///
/// # Examples
///
/// This example tells whether a module itself declares a function, in its
/// file or in a file that it includes, rather than a module that it imports
/// or the core module of Slang:
///
/// ```
/// use slang_compiler::Module;
/// use slang_compiler::reflection::{Decl, Function};
///
/// fn declares(module: &Module, function: Function<'_>) -> bool {
///     let outermost = std::iter::successors(function.decl(), |decl| decl.parent()).last();
///     outermost.is_some() && outermost == module.decl()
/// }
/// # let _ = declares;
/// ```
///
/// A declaration cannot outlive the module that it came from, so this
/// example does not compile:
///
/// ```compile_fail,E0505
/// use slang_compiler::Module;
///
/// fn outlive(module: Module) {
///     let decl = module.decl();
///     drop(module);
///     let _ = decl.map(|decl| decl.kind());
/// }
/// ```
///
/// A declaration handle cannot move to another thread, so this example does
/// not compile:
///
/// ```compile_fail,E0277
/// fn assert_send<T: Send>() {}
/// assert_send::<slang_compiler::reflection::Decl<'static>>();
/// ```
///
/// A declaration handle cannot be shared between threads either, so this
/// example does not compile:
///
/// ```compile_fail,E0277
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<slang_compiler::reflection::Decl<'static>>();
/// ```
#[derive(Clone, Copy)]
pub struct Decl<'a> {
    raw: NonNull<SlangReflectionDecl>,
    session: &'a Session,
}

impl<'a> Decl<'a> {
    /// Wraps a declaration that Slang returned, or returns `None` for null.
    ///
    /// # Safety
    ///
    /// When `raw` is not null, it points to a declaration in the syntax
    /// trees of `session`, which live as long as the session, and `session`
    /// is borrowed for `'a` from the wrapper that the declaration came from.
    /// Breaking this is undefined behaviour.
    pub(crate) unsafe fn from_output(
        raw: *mut SlangReflectionDecl,
        session: &'a Session,
    ) -> Option<Self> {
        NonNull::new(raw).map(|raw| Self { raw, session })
    }

    /// Returns the declaration that this one sits in, such as the structure
    /// of a method, or `None` for the declaration of a module, which sits in
    /// none.
    ///
    /// A file that a module includes with `__include` has a declaration of
    /// its own between its functions and the module.
    ///
    /// # Examples
    ///
    /// See the example of [`Decl`].
    ///
    /// # Panics
    ///
    /// Panics when it is called while another call of this crate into Slang
    /// is in progress on the same thread, because Slang is not reentrant. Only
    /// code that Slang calls back during such a call can do that.
    #[must_use]
    pub fn parent(self) -> Option<Decl<'a>> {
        let raw = guard::call("Decl::parent", || {
            // SAFETY: `self.raw` is a live declaration of `self.session`,
            // which keeps it alive for `'a`, used only on this thread, and
            // the call runs with the Slang call guard raised.
            unsafe {
                guard::abort_on_exception("spReflectionDecl_getParent", || {
                    #[expect(
                        ffi_unwind_calls,
                        reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                    )]
                    spReflectionDecl_getParent(self.raw.as_ptr())
                })
            }
        });
        // SAFETY: Slang returned a declaration of the same session.
        unsafe { Self::from_output(raw, self.session) }
    }

    /// Returns the name of the declaration, or `None` when it has none.
    pub(super) fn name(self) -> Result<Option<&'a str>> {
        let raw = guard::call("Decl::name", || {
            // SAFETY: as for `parent`.
            unsafe {
                guard::abort_on_exception("spReflectionDecl_getName", || {
                    #[expect(
                        ffi_unwind_calls,
                        reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                    )]
                    spReflectionDecl_getName(self.raw.as_ptr())
                })
            }
        });
        // SAFETY: the name is in the name pool of the global session, which
        // the session keeps alive for `'a`.
        unsafe { borrowed_str(raw, Operation::Reflect, "the name of a declaration") }
    }

    /// Returns the kind of the declaration.
    ///
    /// Slang reports [`DeclKind::Unsupported`] for several kinds of
    /// declaration, among them an `extension`, an `interface`, and a file
    /// that a module includes with `__include`.
    ///
    /// # Examples
    ///
    /// This example tells whether a function sits directly in a namespace:
    ///
    /// ```
    /// use slang_compiler::reflection::{Decl, DeclKind, Function};
    ///
    /// fn in_namespace(function: Function<'_>) -> slang_compiler::Result<bool> {
    ///     let parent = function.decl().and_then(Decl::parent);
    ///     Ok(parent.map(Decl::kind).transpose()? == Some(DeclKind::Namespace))
    /// }
    /// # let _ = in_namespace;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error of kind
    /// [`ErrorKind::Unrecognized`](crate::ErrorKind::Unrecognized) when Slang
    /// reports a kind that the Slang header does not list.
    ///
    /// # Panics
    ///
    /// Panics when it is called while another call of this crate into Slang
    /// is in progress on the same thread, because Slang is not reentrant. Only
    /// code that Slang calls back during such a call can do that.
    pub fn kind(self) -> Result<DeclKind> {
        let raw = guard::call("Decl::kind", || {
            // SAFETY: as for `parent`.
            unsafe {
                guard::abort_on_exception("spReflectionDecl_getKind", || {
                    #[expect(
                        ffi_unwind_calls,
                        reason = "Slang is C++, and the call runs inside the abort of an escaping exception"
                    )]
                    spReflectionDecl_getKind(self.raw.as_ptr())
                })
            }
        });
        DeclKind::from_raw(raw)
    }

    /// Returns the pointer to the declaration, for use with the reflection
    /// functions of `slang-compiler-sys` that this crate does not wrap.
    ///
    /// The pointer is valid only while the object that the declaration
    /// borrows lives. Every use of it is unsafe and follows the safety
    /// contract of `slang-compiler-sys`.
    ///
    /// # Examples
    ///
    /// This example counts the declarations inside a declaration through the
    /// raw bindings:
    ///
    /// ```
    /// use slang_compiler::reflection::Decl;
    /// use slang_compiler::slang_compiler_sys::spReflectionDecl_getChildrenCount;
    ///
    /// fn child_count(decl: Decl<'_>) -> u32 {
    ///     // SAFETY: `decl` keeps the declaration alive during the call, and
    ///     // only this thread uses it.
    ///     unsafe { spReflectionDecl_getChildrenCount(decl.as_raw().as_ptr()) }
    /// }
    /// # let _ = child_count;
    /// ```
    #[must_use]
    pub fn as_raw(&self) -> NonNull<SlangReflectionDecl> {
        self.raw
    }
}

impl PartialEq for Decl<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.raw == other.raw
    }
}

impl Eq for Decl<'_> {}

impl Hash for Decl<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.raw.hash(state);
    }
}

impl fmt::Debug for Decl<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Decl")
            .field("raw", &self.raw)
            .finish_non_exhaustive()
    }
}
